//! Short, local spoken receipts for accepted voice commands. The worker and its reply run independently.

use crate::{audio::AudioEngine, omni_realtime::ConversationLanguage};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EN: [&str; 3] = ["I got it.", "Let me think.", "One moment."];
const ZH: [&str; 3] = ["收到。", "让我想想。", "稍等一下。"];
const SAMPLES_PER_MS: usize = 48;
const MAX_CLIP_SAMPLES: usize = 2_000 * SAMPLES_PER_MS;
const RETRY_AFTER: Duration = Duration::from_secs(60);

fn phrases(language: ConversationLanguage) -> &'static [&'static str; 3] {
    match language {
        ConversationLanguage::En => &EN,
        ConversationLanguage::Zh => &ZH,
    }
}

#[derive(Default)]
struct Bank {
    clips: [Option<Arc<[i16]>>; 3],
    last: Option<usize>,
    retry_after: Option<Instant>,
    running: bool,
}

impl Bank {
    fn needs_warmup(&self) -> bool {
        self.clips.iter().any(Option::is_none)
            && self.retry_after.is_none_or(|t| Instant::now() >= t)
    }

    fn next(&mut self, language: ConversationLanguage) -> Option<(&'static str, Arc<[i16]>)> {
        let first = self.last.map_or(0, |i| (i + 1) % self.clips.len());
        for offset in 0..self.clips.len() {
            let i = (first + offset) % self.clips.len();
            if self.last != Some(i) {
                if let Some(clip) = &self.clips[i] {
                    self.last = Some(i);
                    return Some((phrases(language)[i], Arc::clone(clip)));
                }
            }
        }
        None
    }
}

// Each bank owns its synthesis state. Two consecutive voice turns can use
// different languages without invalidating clips or changing the UI locale.
#[derive(Default)]
pub(crate) struct VoiceReceipts {
    en: Mutex<Bank>,
    zh: Mutex<Bank>,
}

impl VoiceReceipts {
    fn bank(&self, language: ConversationLanguage) -> &Mutex<Bank> {
        match language {
            ConversationLanguage::En => &self.en,
            ConversationLanguage::Zh => &self.zh,
        }
    }

    pub(crate) fn warm(self: &Arc<Self>, audio: &Arc<AudioEngine>, language: ConversationLanguage) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut bank = self.bank(language).lock().unwrap();
        if bank.running || !bank.needs_warmup() {
            return;
        }
        bank.running = true;
        let missing = bank.clips.each_ref().map(Option::is_none);
        drop(bank);
        let receipts = Arc::clone(self);
        let audio = Arc::clone(audio);
        runtime.spawn(async move {
            for (i, text) in phrases(language).iter().enumerate() {
                if !missing[i] {
                    continue;
                }
                let result = tokio::time::timeout(
                    Duration::from_secs(12),
                    audio.synthesize_system_in_language(text, None, Some(language)),
                ).await;
                if let Ok(Ok((samples, label))) = result {
                    if label != "tone-fallback" {
                        receipts.bank(language).lock().unwrap().clips[i] = trim_clip(&samples);
                    }
                }
            }
            let mut bank = receipts.bank(language).lock().unwrap();
            bank.retry_after = Some(Instant::now() + RETRY_AFTER);
            bank.running = false;
        });
    }

    pub(crate) fn next(
        &self,
        language: ConversationLanguage,
    ) -> Option<(&'static str, Arc<[i16]>)> {
        self.bank(language).lock().unwrap().next(language)
    }
}

fn trim_clip(samples: &[i16]) -> Option<Arc<[i16]>> {
    let peak = samples.iter().map(|s| s.unsigned_abs()).max()?;
    if peak < 128 {
        return None;
    }
    let threshold = (peak / 100).max(64);
    let voiced = |s: &i16| s.unsigned_abs() >= threshold;
    let first = samples.iter().position(voiced)?;
    let last = samples.iter().rposition(voiced)?;
    if last - first + 1 < 60 * SAMPLES_PER_MS {
        return None;
    }
    let start = first.saturating_sub(20 * SAMPLES_PER_MS);
    let end = (last + 1 + 40 * SAMPLES_PER_MS).min(samples.len());
    // Drop an unexpectedly long rendering whole. Cutting a phrase would sound like an interruption.
    (end - start <= MAX_CLIP_SAMPLES).then(|| Arc::from(&samples[start..end]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{SystemTtsProvider, TtsConfig};
    use std::{future::Future, pin::Pin};
    use tokio::sync::{mpsc, oneshot};

    #[test]
    fn trims_silence_with_natural_margins_and_rejects_unusable_clips() {
        let mut samples = vec![2; 300 * SAMPLES_PER_MS];
        samples[100 * SAMPLES_PER_MS..200 * SAMPLES_PER_MS].fill(i16::MIN);
        let clip = trim_clip(&samples).unwrap();
        assert_eq!(clip.len(), 160 * SAMPLES_PER_MS);
        assert_eq!(clip[20 * SAMPLES_PER_MS], i16::MIN);
        assert!(trim_clip(&[0; 128]).is_none());
        assert!(trim_clip(&[1000]).is_none());
        assert!(trim_clip(&vec![1000; MAX_CLIP_SAMPLES + 1]).is_none());
    }

    #[test]
    fn selects_each_available_phrase_without_immediate_repeats() {
        let mut bank = Bank::default();
        let language = ConversationLanguage::En;
        bank.clips[0] = Some(Arc::from([1]));
        assert_eq!(bank.next(language).unwrap().0, EN[0]);
        assert!(bank.next(language).is_none());
        bank.clips[2] = Some(Arc::from([3]));
        assert_eq!(bank.next(language).unwrap().0, EN[2]);
        assert_eq!(bank.next(language).unwrap().0, EN[0]);
        bank.clips[1] = Some(Arc::from([2]));
        assert_eq!(bank.next(language).unwrap().0, EN[1]);
    }

    type Request = (String, oneshot::Sender<Vec<i16>>);
    struct LocalVoice(&'static str, mpsc::UnboundedSender<Request>);
    impl SystemTtsProvider for LocalVoice {
        fn label(&self) -> &str {
            self.0
        }
        fn synthesize_pcm48k<'a>(
            &'a self,
            text: &'a str,
            _: Option<&'a str>,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<i16>>> + Send + 'a>> {
            Box::pin(async move {
                let (tx, rx) = oneshot::channel();
                self.1.send((text.to_owned(), tx)).unwrap();
                Ok(rx.await?)
            })
        }
    }

    async fn request(rx: &mut mpsc::UnboundedReceiver<Request>) -> Request {
        tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn wait_for_cache(receipts: &VoiceReceipts) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while receipts.zh.lock().unwrap().running || receipts.en.lock().unwrap().running {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn both_languages_warm_once_and_are_ready_for_alternating_commands() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let audio = AudioEngine::new(TtsConfig::default());
        audio
            .attach_system_tts(Some(Arc::new(LocalVoice("local-speech", tx))))
            .await;
        let receipts = Arc::new(VoiceReceipts::default());
        let en = ConversationLanguage::En;
        let zh = ConversationLanguage::Zh;
        receipts.warm(&audio, zh);
        receipts.warm(&audio, en);
        receipts.warm(&audio, en);
        let mut synthesized = Vec::new();
        for _ in 0..6 {
            let (text, result) = request(&mut rx).await;
            let amplitude = if text.is_ascii() { 600 } else { 700 };
            synthesized.push(text);
            result.send(vec![amplitude; 4000]).unwrap();
        }
        wait_for_cache(&receipts).await;
        for i in 0..3 {
            for (language, expected, amplitude) in [(en, EN[i], 600), (zh, ZH[i], 700)] {
                assert!(synthesized.iter().any(|s| s == expected));
                let (text, clip) = receipts.next(language).unwrap();
                assert_eq!(text, expected);
                assert_eq!(clip[0], amplitude);
                receipts.warm(&audio, language);
                assert!(!receipts.bank(language).lock().unwrap().running);
            }
        }
    }

    #[tokio::test]
    async fn skips_tone_fallback_and_limits_retries() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let audio = AudioEngine::new(TtsConfig::default());
        audio
            .attach_system_tts(Some(Arc::new(LocalVoice("tone-fallback", tx))))
            .await;
        let receipts = Arc::new(VoiceReceipts::default());
        receipts.warm(&audio, ConversationLanguage::En);
        for _ in EN {
            request(&mut rx).await.1.send(vec![1000; 4000]).unwrap();
        }
        wait_for_cache(&receipts).await;
        assert!(receipts.next(ConversationLanguage::En).is_none());
        receipts.warm(&audio, ConversationLanguage::En);
        assert!(!receipts.en.lock().unwrap().running);
    }
}

//! Dynamic bilingual (Mandarin + English) phoneme compiler for `sherpa-onnx-kws-zipformer-zh-en-3M`.
//!
//! Converts any user-configured robot call-name (e.g. `Beni`, `班尼`, `团子`, `Milo`) and wake phrases
//! into exact space-separated `tokens.txt` symbols (`B EH1 N IY0 @Beni`, `b ān n í @班尼`) at runtime,
//! with zero model retraining required.

use pinyin::ToPinyin;
use std::collections::{HashMap, HashSet};
use std::path::Path;

const MANDARIN_INITIALS: &[&str] = &[
    "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x", "r",
    "z", "c", "s", "y", "w",
];

/// Loaded token inventory (`tokens.txt`) + English ARPAbet lexicon (`en.phone`).
#[derive(Debug, Clone)]
pub struct PhonemeLexicon {
    tokens: HashSet<String>,
    en_phone: HashMap<String, Vec<String>>,
}

impl PhonemeLexicon {
    pub fn load(tokens_path: &Path, en_phone_path: Option<&Path>) -> anyhow::Result<Self> {
        let tokens_txt = std::fs::read_to_string(tokens_path)?;
        let mut tokens = HashSet::new();
        for line in tokens_txt.lines() {
            if let Some(tok) = line.split_whitespace().next() {
                tokens.insert(tok.to_string());
            }
        }

        let mut en_phone = HashMap::new();
        if let Some(p) = en_phone_path {
            if p.exists() {
                if let Ok(raw) = std::fs::read_to_string(p) {
                    for line in raw.lines() {
                        let mut parts = line.split_whitespace();
                        let Some(word) = parts.next() else {
                            continue;
                        };
                        let key = word.to_ascii_uppercase();
                        // Strip alternate-pronunciation suffix `(2)` — keep first primary pronunciation
                        if key.contains('(') {
                            continue;
                        }
                        let phones: Vec<String> = parts
                            .filter(|ph| tokens.contains(*ph))
                            .map(str::to_string)
                            .collect();
                        if !phones.is_empty() {
                            en_phone.entry(key).or_insert(phones);
                        }
                    }
                }
            }
        }
        // Always guarantee core default robot/wake words even without `en.phone`
        for (w, ph) in [
            ("BENI", &["B", "EH1", "N", "IY0"][..]),
            ("BENNY", &["B", "EH1", "N", "IY0"][..]),
            ("HEY", &["HH", "EY1"][..]),
            ("HI", &["HH", "AY1"][..]),
            ("HELLO", &["HH", "AH0", "L", "OW1"][..]),
            ("OKAY", &["OW2", "K", "EY1"][..]),
            ("OK", &["OW2", "K", "EY1"][..]),
        ] {
            en_phone
                .entry(w.to_string())
                .or_insert_with(|| ph.iter().map(|s| (*s).to_string()).collect());
        }

        Ok(Self { tokens, en_phone })
    }

    pub fn token_count(&self) -> usize {
        self.tokens.len()
    }

    /// Split a single toned Mandarin pinyin syllable (e.g. `"bān"`, `"nǚ"`, `"ér"`) into exact
    /// `tokens.txt` pieces (`["b", "ān"]`, `["n", "ǚ"]`, `["ér"]`).
    fn split_mandarin_syllable(&self, syl: &str) -> Option<Vec<String>> {
        let s = syl.trim().to_lowercase();
        if s.is_empty() {
            return None;
        }
        // Handle bare zero-initial syllables first (e.g. "ān", "ér", "ài")
        if self.tokens.contains(&s) {
            return Some(vec![s]);
        }
        for init in MANDARIN_INITIALS {
            if let Some(rest) = s.strip_prefix(init) {
                if rest.is_empty() {
                    continue;
                }
                if self.tokens.contains(*init) && self.tokens.contains(rest) {
                    return Some(vec![(*init).to_string(), rest.to_string()]);
                }
                // Handle `j/q/x/y` + `ü` mapped to `u` in tokens.txt (e.g. `yüē` -> `y uē`)
                let norm_u = rest
                    .replace('ǖ', "ū")
                    .replace('ǘ', "ú")
                    .replace('ǚ', "ǔ")
                    .replace('ǜ', "ù")
                    .replace('ü', "u");
                if self.tokens.contains(*init) && self.tokens.contains(&norm_u) {
                    return Some(vec![(*init).to_string(), norm_u]);
                }
                // Fallback: strip tone if exact toned final is absent
                let stripped = strip_pinyin_tone(&norm_u);
                if self.tokens.contains(*init) && self.tokens.contains(&stripped) {
                    return Some(vec![(*init).to_string(), stripped]);
                }
            }
        }
        let stripped = strip_pinyin_tone(&s);
        if self.tokens.contains(&stripped) {
            return Some(vec![stripped]);
        }
        None
    }

    /// Approximate ARPAbet phonemes for an OOV English nickname (e.g. custom short call-name).
    fn fallback_en_word(&self, word: &str) -> Vec<String> {
        let lower = word.to_ascii_lowercase();
        let bytes = lower.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let rem = &lower[i..];
            let (ph, step): (&str, usize) = if rem.starts_with("sh") {
                ("SH", 2)
            } else if rem.starts_with("ch") {
                ("CH", 2)
            } else if rem.starts_with("th") {
                ("TH", 2)
            } else if rem.starts_with("ng") {
                ("NG", 2)
            } else if rem.starts_with("ee") || rem.starts_with("ea") {
                ("IY1", 2)
            } else if rem.starts_with("oo") {
                ("UW1", 2)
            } else if rem.starts_with("ai") || rem.starts_with("ay") {
                ("EY1", 2)
            } else {
                let c = bytes[i] as char;
                let p = match c {
                    'a' => "AE1",
                    'b' => "B",
                    'c' | 'k' => "K",
                    'd' => "D",
                    'e' => "EH1",
                    'f' => "F",
                    'g' => "G",
                    'h' => "HH",
                    'i' | 'y' => "IY0",
                    'j' => "JH",
                    'l' => "L",
                    'm' => "M",
                    'n' => "N",
                    'o' => "OW1",
                    'p' => "P",
                    'r' => "R",
                    's' => "S",
                    't' => "T",
                    'u' => "AH1",
                    'v' => "V",
                    'w' => "W",
                    'z' => "Z",
                    _ => "",
                };
                (p, 1)
            };
            if !ph.is_empty() && self.tokens.contains(ph) {
                out.push(ph.to_string());
            }
            i += step;
        }
        out
    }

    /// Convert any mixed Chinese/English phrase into a `tokens.txt` symbol sequence.
    pub fn phrase_to_tokens(&self, phrase: &str) -> Vec<String> {
        let mut tokens = Vec::new();
        let mut ascii_buf = String::new();

        let flush_ascii = |buf: &mut String, out: &mut Vec<String>| {
            if buf.is_empty() {
                return;
            }
            let key = buf.to_ascii_uppercase();
            if let Some(phones) = self.en_phone.get(&key) {
                out.extend(phones.iter().cloned());
            } else if buf.len() >= 2 {
                out.extend(self.fallback_en_word(buf));
            }
            buf.clear();
        };

        for ch in phrase.chars() {
            if ch.is_ascii_alphabetic() {
                ascii_buf.push(ch);
            } else {
                flush_ascii(&mut ascii_buf, &mut tokens);
                if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
                    if let Some(py) = ch.to_pinyin() {
                        if let Some(parts) = self.split_mandarin_syllable(py.with_tone()) {
                            tokens.extend(parts);
                        }
                    }
                }
            }
        }
        flush_ascii(&mut ascii_buf, &mut tokens);
        tokens
    }

    /// General Mandarin calling-intonation tone-relaxation for any Chinese wake phrase.
    ///
    /// In natural conversational Mandarin (and WenetSpeech-trained acoustic models), the final
    /// syllable of a call-name frequently shifts tone (e.g. `尼 ní -> nǐ` due to high acoustic
    /// prior on `你`, or diminutive `子 zǐ <-> zi`). Generating at most one natural tone variant
    /// per phrase improves recall for ALL Chinese/bilingual call-names without overfitting.
    fn mandarin_tone_relaxed_variant(&self, toks: &[String]) -> Option<Vec<String>> {
        let len = toks.len();
        if len < 2 {
            return None;
        }
        let init = toks[len - 2].as_str();
        let fin = toks[len - 1].as_str();
        let alt_fin: Option<&str> = match (init, fin) {
            ("n", "í") => Some("ǐ"),
            ("z", "ǐ") => Some("i"),
            ("z", "i") => Some("ǐ"),
            ("b", "āo") => Some("ǎo"),
            ("l", "í") => Some("ǐ"),
            ("m", "í") => Some("ǐ"),
            ("d", "í") => Some("ǐ"),
            _ => None,
        };
        let alt = alt_fin?;
        if !self.tokens.contains(alt) {
            return None;
        }
        let mut out = toks.to_vec();
        out[len - 1] = alt.to_string();
        Some(out)
    }

    /// Compile a multi-line Sherpa-ONNX `keywords` specification for `robot_name` and `wake_words`.
    ///
    /// Each keyword tag is prefixed with `G__` (high-confidence 3+ syllable greeting phrase safe for
    /// instant <100 ms wake) or `B__` (short 2-syllable bare call-name that pairs with Stage-2
    /// on-device verification when available to keep living-room false alarms near 0%).
    pub fn compile_keywords(
        &self,
        robot_name: &str,
        wake_words: &[String],
    ) -> (String, Vec<String>) {
        let canonical = {
            let t = robot_name.trim();
            if t.is_empty() { "Beni" } else { t }
        };

        // (display_label, boost, threshold, high_confidence)
        let mut candidates: Vec<(String, f32, f32, bool)> = Vec::new();
        let is_default_beni = canonical.eq_ignore_ascii_case("beni")
            || canonical == "班尼"
            || canonical == "本尼";

        if is_default_beni {
            candidates.push(("Hey Beni".into(), 2.2, 0.22, true));
            candidates.push(("Hi Beni".into(), 2.2, 0.22, true));
            candidates.push(("嘿班尼".into(), 2.2, 0.22, true));
            candidates.push(("嗨班尼".into(), 2.2, 0.22, true));
            candidates.push(("你好班尼".into(), 2.0, 0.22, true));
            candidates.push(("Beni".into(), 1.9, 0.26, false));
            candidates.push(("班尼".into(), 1.9, 0.26, false));
            candidates.push(("本尼".into(), 1.8, 0.26, false));
            candidates.push(("贝尼".into(), 1.8, 0.26, false));
        } else {
            let cjk_count = canonical
                .chars()
                .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
                .count();
            if cjk_count > 0 {
                candidates.push((format!("嘿{canonical}"), 2.2, 0.22, true));
                candidates.push((format!("嗨{canonical}"), 2.2, 0.22, true));
                candidates.push((format!("你好{canonical}"), 2.0, 0.22, true));
                let bare_hc = cjk_count >= 3;
                candidates.push((canonical.to_string(), 1.9, if bare_hc { 0.24 } else { 0.26 }, bare_hc));
            } else {
                candidates.push((format!("Hey {canonical}"), 2.2, 0.22, true));
                candidates.push((format!("Hi {canonical}"), 2.2, 0.22, true));
                let bare_hc = canonical.split_whitespace().count() >= 2;
                candidates.push((canonical.to_string(), 1.9, if bare_hc { 0.24 } else { 0.26 }, bare_hc));
            }
        }

        // Include any additional user-configured wake words (skip 1-char stray entries like "嗨")
        for raw in wake_words {
            let w = raw.trim();
            if w.is_empty() || w.chars().count() < 2 {
                continue;
            }
            if candidates
                .iter()
                .any(|(existing, _, _, _)| existing.eq_ignore_ascii_case(w))
            {
                continue;
            }
            let cjk_count = w
                .chars()
                .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
                .count();
            let high_conf = cjk_count >= 3 || w.split_whitespace().count() >= 2;
            let thresh = if high_conf { 0.24 } else { 0.30 };
            candidates.push((w.to_string(), 1.5, thresh, high_conf));
        }

        let mut lines = Vec::new();
        let mut active_labels = Vec::new();
        let mut seen_seq = HashSet::new();

        // Cover common alternate English vowel realizations of default "Beni" (Bay-nee / Bee-nee)
        if is_default_beni {
            for (seq, boost, thresh, tag) in [
                ("HH EY1 B EY1 N IY0", 2.2f32, 0.22f32, "G__Hey_Beni"),
                ("HH AY1 B EY1 N IY0", 2.2f32, 0.22f32, "G__Hi_Beni"),
                ("B EY1 N IY0", 1.9f32, 0.26f32, "B__Beni"),
                ("B IY1 N IY0", 1.8f32, 0.28f32, "B__Beni"),
            ] {
                if seen_seq.insert(seq.to_string()) {
                    lines.push(format!("{seq} :{boost:.2} #{thresh:.2} @{tag}"));
                }
            }
        }

        for (label, boost, thresh, high_conf) in candidates {
            let toks = self.phrase_to_tokens(&label);
            if toks.len() < 2 {
                continue;
            }
            let prefix = if high_conf { "G__" } else { "B__" };
            let tag = format!("{prefix}{}", label.replace(' ', "_"));
            let mut added_any = false;

            let seq = toks.join(" ");
            if seen_seq.insert(seq.clone()) {
                lines.push(format!("{seq} :{boost:.2} #{thresh:.2} @{tag}"));
                added_any = true;
            }
            if lines.len() < 28 {
                if let Some(alt_toks) = self.mandarin_tone_relaxed_variant(&toks) {
                    let alt_seq = alt_toks.join(" ");
                    if seen_seq.insert(alt_seq.clone()) {
                        lines.push(format!("{alt_seq} :{boost:.2} #{thresh:.2} @{tag}"));
                        added_any = true;
                    }
                }
            }
            if added_any && !active_labels.iter().any(|l| l == &label) {
                active_labels.push(label);
            }
            if lines.len() >= 28 {
                break;
            }
        }

        (lines.join("\n"), active_labels)
    }
}

fn strip_pinyin_tone(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'ā' | 'á' | 'ǎ' | 'à' => 'a',
            'ē' | 'é' | 'ě' | 'è' => 'e',
            'ī' | 'í' | 'ǐ' | 'ì' => 'i',
            'ō' | 'ó' | 'ǒ' | 'ò' => 'o',
            'ū' | 'ú' | 'ǔ' | 'ù' => 'u',
            'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' => 'u',
            'ń' | 'ň' | 'ǹ' => 'n',
            'ḿ' => 'm',
            _ => c,
        })
        .collect()
}

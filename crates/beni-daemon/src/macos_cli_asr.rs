//! Optional, on-device Apple Speech for the standalone macOS daemon.
use anyhow::{Context, Result, ensure};
use beni_daemon::{
    audio::{SystemAsrProvider, encode_pcm16_wav},
    core::BeniCore,
    omni_realtime::{ConversationLanguage, OmniRealtimeManager},
};
use std::{
    fs::{self, DirBuilder, Permissions},
    future::Future,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::{process::Command, time::timeout};
use uuid::Uuid;

struct HelperDirectory(PathBuf);

impl Drop for HelperDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Recording(PathBuf);

impl Drop for Recording {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct MacAsr {
    directory: HelperDirectory,
    languages: Vec<String>,
    omni: Arc<OmniRealtimeManager>,
}

impl MacAsr {
    async fn open(omni: Arc<OmniRealtimeManager>) -> Result<Self> {
        // Embed the helper so a copied or cargo-installed daemon remains self-contained.
        let path = std::env::temp_dir().join(format!("beni-asr-{}", Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&path)?;
        let directory = HelperDirectory(path);
        let executable = directory.0.join("speech");
        fs::write(
            &executable,
            include_bytes!(concat!(env!("OUT_DIR"), "/beni-macos-asr")),
        )?;
        fs::set_permissions(&executable, Permissions::from_mode(0o700))?;
        let result = timeout(
            Duration::from_secs(5),
            Command::new(&executable)
                .arg("--installed")
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        ensure!(
            result.status.success(),
            "Apple SpeechTranscriber is unavailable"
        );
        let languages = String::from_utf8(result.stdout)?
            .lines()
            .filter(|lang| matches!(*lang, "en" | "zh"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        ensure!(
            !languages.is_empty(),
            "no English or Mandarin on-device speech assets are installed"
        );
        Ok(Self {
            directory,
            languages,
            omni,
        })
    }
}

impl SystemAsrProvider for MacAsr {
    fn supports_language(&self, language: ConversationLanguage) -> bool {
        self.languages.iter().any(|lang| lang == language.code())
    }

    fn transcribe_pcm16k<'a>(
        &'a self,
        pcm: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<String>> + Send + 'a>> {
        Box::pin(async move {
            let language = self.omni.conversation_language().await;
            ensure!(
                self.supports_language(language),
                "No installed Apple speech model for {}",
                language.code()
            );
            ensure!(pcm.len() % 2 == 0, "Invalid PCM16 audio length");
            if pcm.is_empty() {
                return Ok(String::new());
            }
            let wav = Recording(self.directory.0.join(format!("{}.wav", Uuid::new_v4())));
            let samples: Vec<_> = pcm
                .chunks_exact(2)
                .map(|p| i16::from_le_bytes([p[0], p[1]]))
                .collect();
            tokio::fs::write(&wav.0, encode_pcm16_wav(&samples, 16_000)).await?;
            let result = timeout(
                Duration::from_secs(40),
                Command::new(self.directory.0.join("speech"))
                    .args([language.code()])
                    .arg(&wav.0)
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            .context("Apple speech recognition timed out")??;
            ensure!(
                result.status.success(),
                "Apple speech recognition failed: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            );
            Ok(String::from_utf8(result.stdout)?.trim().to_owned())
        })
    }
}

pub async fn attach(core: &BeniCore, omni: Arc<OmniRealtimeManager>) {
    match MacAsr::open(omni).await {
        Ok(provider) => core.audio.attach_system_asr(Some(Arc::new(provider))).await,
        Err(err) => tracing::debug!("Local Apple speech recognition unavailable: {err}"),
    }
}

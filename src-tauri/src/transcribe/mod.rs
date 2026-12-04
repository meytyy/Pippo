//! Speech-to-text engines behind a common [`Transcriber`] trait.

pub mod filter;
pub mod local;
pub mod models;
pub mod openai;
pub mod worker;

/// Options shared by all engines.
#[derive(Debug, Clone, Default)]
pub struct TranscribeOptions {
    /// ISO-639-1 code, `None` = auto-detect.
    pub language: Option<String>,
    /// Initial prompt / vocabulary hint.
    pub prompt: Option<String>,
}

impl TranscribeOptions {
    pub fn from_settings(s: &crate::settings::Settings) -> Self {
        let language = match s.language.trim() {
            "" | "auto" => None,
            l if l.len() <= 8 && l.chars().all(|c| c.is_ascii_alphabetic() || c == '-') => {
                Some(l.to_ascii_lowercase())
            }
            _ => None,
        };
        // NUL would make whisper-rs' CString conversion panic.
        let mut prompt = s.prompt.replace('\0', " ").trim().to_string();
        // Whisper follows the style of its prompt. A short mixed RU/EN sentence keeps
        // English terms in Latin script and enables punctuation for Russian speech.
        if prompt.is_empty() && language.as_deref() == Some("ru") {
            prompt = "Привет! Сегодня обсудим pull request, deploy и code review.".into();
        }
        Self {
            language,
            prompt: (!prompt.is_empty()).then_some(prompt),
        }
    }
}

/// A blocking speech-to-text engine. Input is 16 kHz mono f32.
pub trait Transcriber: Send + Sync {
    fn name(&self) -> &'static str;
    fn transcribe(&self, audio: &[f32], opts: &TranscribeOptions) -> anyhow::Result<String>;
}

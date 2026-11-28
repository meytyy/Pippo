//! OpenAI Whisper API (or any compatible `/audio/transcriptions` endpoint:
//! Groq, local faster-whisper servers, etc.).

use std::time::Duration;

use anyhow::{anyhow, Context};
use serde::Deserialize;

use super::{filter, TranscribeOptions, Transcriber};
use crate::audio::dsp::WHISPER_RATE;

pub struct OpenAiTranscriber {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
}

#[derive(Deserialize)]
struct Response {
    text: String,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: Option<ErrorDetail>,
}
#[derive(Deserialize)]
struct ErrorDetail {
    message: Option<String>,
}

impl OpenAiTranscriber {
    fn endpoint(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        if base.ends_with("/audio/transcriptions") {
            base.to_string()
        } else {
            format!("{base}/audio/transcriptions")
        }
    }

    async fn request(&self, wav: Vec<u8>, opts: &TranscribeOptions) -> anyhow::Result<String> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90))
            .user_agent(concat!("Pippo/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let file = reqwest::multipart::Part::bytes(wav)
            .file_name("speech.wav")
            .mime_str("audio/wav")?;
        let mut form = reqwest::multipart::Form::new()
            .part("file", file)
            .text("model", self.model.trim().to_string())
            .text("response_format", "json")
            .text("temperature", "0");
        if let Some(lang) = &opts.language {
            form = form.text("language", lang.clone());
        }
        if let Some(prompt) = &opts.prompt {
            form = form.text("prompt", prompt.clone());
        }
        let mut req = client.post(self.endpoint()).multipart(form);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|e| {
            if e.is_timeout() {
                anyhow!("API не ответил вовремя")
            } else {
                anyhow!("нет соединения с API: {e}")
            }
        })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let detail = serde_json::from_str::<ErrorBody>(&body)
                .ok()
                .and_then(|b| b.error)
                .and_then(|e| e.message)
                .unwrap_or_else(|| body.chars().take(200).collect());
            tracing::warn!("API error {status}: {detail}");
            return Err(match status.as_u16() {
                401 | 403 => anyhow!("неверный API-ключ"),
                404 => anyhow!("неверный адрес API или модель"),
                413 => anyhow!("запись слишком длинная для API"),
                429 => anyhow!("лимит API исчерпан, попробуйте позже"),
                _ => anyhow!("API: {status}"),
            });
        }
        let parsed: Response = serde_json::from_str(&body).context("неожиданный ответ API")?;
        Ok(parsed.text)
    }
}

impl Transcriber for OpenAiTranscriber {
    fn name(&self) -> &'static str {
        "api"
    }

    fn transcribe(&self, audio: &[f32], opts: &TranscribeOptions) -> anyhow::Result<String> {
        if self.api_key.is_none() && self.base_url.contains("api.openai.com") {
            return Err(anyhow!("добавьте API-ключ в настройках"));
        }
        let wav = encode_wav(audio);
        let text = tauri::async_runtime::block_on(self.request(wav, opts))?;
        Ok(filter::clean_segments(&[text]))
    }
}

/// 16-bit PCM mono WAV at 16 kHz.
pub fn encode_wav(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&WHISPER_RATE.to_le_bytes());
    out.extend_from_slice(&(WHISPER_RATE * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

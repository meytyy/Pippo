//! Persistent user settings (JSON in the app config dir) + API key in the OS keychain.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::transcribe::models::ModelId;

const KEYRING_SERVICE: &str = "app.pippo.voice";
const KEYRING_USER: &str = "whisper-api-key";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordMode {
    /// Press once to start, press again to stop.
    Toggle,
    /// Hold to record, release to transcribe.
    PushToTalk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EngineKind {
    Local,
    Api,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PasteMethod {
    /// Clipboard + Cmd/Ctrl+V, previous clipboard restored afterwards.
    Clipboard,
    /// Type character by character (slower, but works where paste is blocked).
    Type,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub hotkey: String,
    pub mode: RecordMode,
    /// cpal device id (as string); `None` = system default input.
    pub microphone: Option<String>,
    pub engine: EngineKind,
    pub model: ModelId,
    /// The model follows the hardware recommendation (Pippo downloads and switches
    /// to it by itself). Cleared once the user picks a model.
    pub model_auto: bool,
    /// Run whisper.cpp on the GPU when this build and machine have one.
    pub use_gpu: bool,
    /// `"auto"` or an ISO-639-1 code.
    pub language: String,
    /// Extra vocabulary / style hint fed to Whisper as the initial prompt.
    pub prompt: String,
    pub api_base_url: String,
    pub api_model: String,
    pub autostart: bool,
    pub sounds: bool,
    /// Unload the local model after this many idle minutes (0 = keep loaded).
    pub unload_after_min: u32,
    pub paste_method: PasteMethod,
    pub onboarding_done: bool,
    /// App version whose GPU shaders were last compiled (see `warm_up_after_update`).
    #[serde(default)]
    pub warmed_version: String,
    /// Schema version, for one-time migrations of old defaults (0 = before 0.2).
    /// Field-level default: a file without the key is old (0), not current.
    #[serde(default)]
    pub settings_version: u32,
}

/// Current [`Settings::settings_version`].
const SETTINGS_VERSION: u32 = 2;

pub fn default_hotkey() -> &'static str {
    if cfg!(target_os = "macos") {
        "Alt+Space"
    } else {
        "Ctrl+Shift+Space"
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: default_hotkey().to_string(),
            mode: RecordMode::Toggle,
            microphone: None,
            engine: EngineKind::Local,
            model: ModelId::recommended(),
            model_auto: true,
            use_gpu: true,
            language: "auto".into(),
            prompt: String::new(),
            api_base_url: "https://api.openai.com/v1".into(),
            api_model: "whisper-1".into(),
            autostart: true,
            sounds: true,
            // The model process is cheap to restart (it loads while the user speaks),
            // so it does not sit in RAM for long. 0 = keep it loaded.
            unload_after_min: 2,
            paste_method: PasteMethod::Clipboard,
            onboarding_done: false,
            settings_version: SETTINGS_VERSION,
            warmed_version: String::new(),
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
    inner: RwLock<Settings>,
}

impl SettingsStore {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("settings.json");
        let inner = match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<Settings>(&raw).unwrap_or_else(|e| {
                tracing::warn!("settings.json is invalid ({e}), using defaults");
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        let store = Self {
            path,
            inner: RwLock::new(inner),
        };
        store.migrate();
        store
    }

    /// One-time updates of values that were defaults in older versions.
    fn migrate(&self) {
        let s = self.get();
        if s.settings_version >= SETTINGS_VERSION || !self.path.exists() {
            return;
        }
        let res = self.update(|s| {
            if s.settings_version < 2 && s.unload_after_min == 10 {
                // 0.1.x kept the model 10 min by default; now it is 2 (still configurable).
                s.unload_after_min = 2;
            }
            s.settings_version = SETTINGS_VERSION;
        });
        if let Err(e) = res {
            tracing::warn!("settings migration: {e:#}");
        }
    }

    pub fn get(&self) -> Settings {
        self.inner.read().clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut Settings)) -> anyhow::Result<Settings> {
        let snapshot = {
            let mut guard = self.inner.write();
            f(&mut guard);
            guard.clone()
        };
        self.save(&snapshot)?;
        Ok(snapshot)
    }

    fn save(&self, s: &Settings) -> anyhow::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).context("create config dir")?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(s)?).context("write settings")?;
        fs::rename(&tmp, &self.path).context("replace settings")?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// API key — kept out of settings.json, stored in Keychain / Credential Manager.
// ---------------------------------------------------------------------------

fn key_entry() -> anyhow::Result<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).context("open keychain entry")
}

pub fn api_key() -> Option<String> {
    let entry = key_entry().ok()?;
    match entry.get_password() {
        Ok(k) if !k.trim().is_empty() => Some(k),
        Ok(_) => None,
        Err(e) => {
            tracing::debug!("no API key in keychain: {e}");
            None
        }
    }
}

pub fn set_api_key(key: &str) -> anyhow::Result<()> {
    let entry = key_entry()?;
    let key = key.trim();
    if key.is_empty() {
        // Deleting a missing entry is fine.
        let _ = entry.delete_credential();
        return Ok(());
    }
    entry.set_password(key).context("save API key to keychain")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_old_unload_default() {
        let dir = std::env::temp_dir().join(format!("pippo-settings-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), r#"{"unloadAfterMin":10,"onboardingDone":true}"#).unwrap();
        let s = SettingsStore::load(&dir).get();
        assert_eq!(s.unload_after_min, 2);
        assert_eq!(s.settings_version, SETTINGS_VERSION);
        assert!(s.model_auto && s.use_gpu);
        // A deliberate choice made after the migration is kept.
        std::fs::write(dir.join("settings.json"), r#"{"unloadAfterMin":10,"settingsVersion":2}"#).unwrap();
        assert_eq!(SettingsStore::load(&dir).get().unload_after_min, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

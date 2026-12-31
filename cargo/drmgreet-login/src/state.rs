use drmgreet_core::Result;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fs, os::unix::fs::OpenOptionsExt, path::Path};

const STATE_PATH: &str = "/var/cache/drmgreet/state.json";

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct State {
    pub(crate) last_user: String,
    pub(crate) sessions: HashMap<String, String>,
}

impl State {
    pub(crate) fn load() -> Self {
        fs::read(STATE_PATH)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self) -> Result<()> {
        let path = Path::new(STATE_PATH);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        let result = (|| {
            serde_json::to_writer(&mut file, self)?;
            drop(file);
            fs::rename(&temp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
}

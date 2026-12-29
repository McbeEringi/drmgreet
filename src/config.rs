use crate::Result;
use serde::Deserialize;
use std::{env, fs, io, path::PathBuf};

const CONFIG_PATH: &str = "/etc/drmgreet/config.toml";

#[derive(Deserialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    pub(crate) greeting: String,
    pub(crate) time_format: String,
    pub(crate) default_session: String,
    pub(crate) font: String,
    pub(crate) drm_device: Option<PathBuf>,
    pub(crate) session_dirs: Option<Vec<PathBuf>>,
    pub(crate) state: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            greeting: "Welcome back!".into(),
            time_format: "%F %R".into(),
            default_session: "hyprland".into(),
            font: "monospace".into(),
            drm_device: None,
            session_dirs: None,
            state: None,
        }
    }
}

impl Settings {
    pub(crate) fn load(preview: bool) -> Result<Self> {
        let mut settings: Self = match fs::read_to_string(CONFIG_PATH) {
            Ok(contents) => {
                toml::from_str(&contents).map_err(|error| format!("{CONFIG_PATH}: {error}"))?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(format!("{CONFIG_PATH}: {error}").into()),
        };
        if preview {
            settings.state = None;
        } else if settings.state.is_none() {
            settings.state =
                Some(default_state().ok_or(
                    "set state in /etc/drmgreet/config.toml or set HOME or XDG_CACHE_HOME",
                )?);
        }
        Ok(settings)
    }
}

fn default_state() -> Option<PathBuf> {
    let cache = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    let state = cache.join("drmgreet/state.json");
    let legacy = cache.join("minimal-greeter/state.json");
    Some(if !state.exists() && legacy.is_file() {
        legacy
    } else {
        state
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_matches_the_builtin_defaults() -> Result<()> {
        let template: Settings = toml::from_str(include_str!("../config.toml"))?;
        assert_eq!(template, Settings::default());
        Ok(())
    }

    #[test]
    fn a_partial_config_keeps_omitted_defaults() -> Result<()> {
        let settings: Settings = toml::from_str(
            "greeting = 'こんにちは'\nsession_dirs = ['/usr/share/wayland-sessions']",
        )?;
        assert_eq!(
            settings,
            Settings {
                greeting: "こんにちは".into(),
                session_dirs: Some(vec!["/usr/share/wayland-sessions".into()]),
                ..Settings::default()
            }
        );
        Ok(())
    }
}

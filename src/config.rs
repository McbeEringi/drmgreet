use crate::Result;
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};

const CONFIG_PATH: &str = "/etc/drmgreet/config.toml";

#[derive(Deserialize, Serialize)]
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
            state: Some("/var/cache/drmgreet/state.json".into()),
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
        }
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_matches_the_builtin_defaults() -> Result<()> {
        let generated = toml::to_string_pretty(&Settings::default())?;
        let template: Settings = toml::from_str(&generated)?;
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

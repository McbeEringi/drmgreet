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
    pub(crate) show_startup_time: bool,
    pub(crate) default_session: String,
    pub(crate) font: String,
    pub(crate) drm_device: Option<PathBuf>,
    pub(crate) shader_path: PathBuf,
    pub(crate) session_dirs: Option<Vec<PathBuf>>,
    pub(crate) state: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            greeting: "Welcome back!".into(),
            time_format: "%F %R".into(),
            show_startup_time: false,
            default_session: "hyprland".into(),
            font: "monospace".into(),
            drm_device: None,
            shader_path: PathBuf::new(),
            session_dirs: None,
            state: Some("/var/cache/drmgreet/state.json".into()),
        }
    }
}

impl Settings {
    pub(crate) fn default_config_toml() -> Result<String> {
        // TOML has no null value, so show usable examples for optional settings.
        let template = Self {
            drm_device: Some("/dev/dri/card0".into()),
            session_dirs: Some(vec![
                "/usr/local/share/wayland-sessions".into(),
                "/usr/share/wayland-sessions".into(),
            ]),
            ..Self::default()
        };
        Ok(toml::to_string_pretty(&template)?)
    }

    #[cfg(feature = "gles")]
    pub(crate) fn resolved_shader_path(&self) -> Option<PathBuf> {
        use std::path::Path;

        (!self.shader_path.as_os_str().is_empty())
            .then(|| Path::new(CONFIG_PATH).with_file_name(&self.shader_path))
    }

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
    fn template_includes_optional_fields_and_keeps_other_defaults() -> Result<()> {
        let generated = Settings::default_config_toml()?;
        let mut template: Settings = toml::from_str(&generated)?;
        assert!(template.drm_device.take().is_some());
        assert!(template.session_dirs.take().is_some());
        assert_eq!(template, Settings::default());
        Ok(())
    }

    #[cfg(feature = "gles")]
    #[test]
    fn shader_paths_are_relative_to_the_config_directory() -> Result<()> {
        assert!(Settings::default().resolved_shader_path().is_none());
        let settings: Settings = toml::from_str("shader_path = 'shaders/background.frag'")?;
        assert_eq!(
            settings.resolved_shader_path(),
            Some("/etc/drmgreet/shaders/background.frag".into()),
        );
        Ok(())
    }

    #[test]
    fn a_partial_config_keeps_omitted_defaults() -> Result<()> {
        let settings: Settings = toml::from_str(
            "greeting = 'こんにちは'\nshow_startup_time = true\nsession_dirs = ['/usr/share/wayland-sessions']",
        )?;
        assert_eq!(
            settings,
            Settings {
                greeting: "こんにちは".into(),
                show_startup_time: true,
                session_dirs: Some(vec!["/usr/share/wayland-sessions".into()]),
                ..Settings::default()
            }
        );
        Ok(())
    }
}

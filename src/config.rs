use crate::Result;
use serde::{Deserialize, Serialize};
use std::{fs, io, num::NonZeroU16, path::PathBuf};

const CONFIG_PATH: &str = "/etc/drmgreet/config.toml";

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    pub(crate) greeting: GreetingSettings,
    pub(crate) show_startup_time: bool,
    pub(crate) default_session: String,
    pub(crate) font: String,
    pub(crate) field_width: NonZeroU16,
    pub(crate) field_padding: u16,
    pub(crate) field_gap: u16,
    pub(crate) field_radius: u16,
    pub(crate) panel_padding: u16,
    pub(crate) session_dirs: Option<Vec<PathBuf>>,
    pub(crate) animation: AnimationSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            greeting: GreetingSettings::default(),
            show_startup_time: false,
            default_session: "hyprland".into(),
            font: "monospace".into(),
            field_width: NonZeroU16::new(320).unwrap(),
            field_padding: 4,
            field_gap: 4,
            field_radius: 6,
            panel_padding: 8,
            session_dirs: None,
            animation: AnimationSettings::default(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(default, deny_unknown_fields)]
pub(crate) struct GreetingSettings {
    pub(crate) cmd: String,
    pub(crate) update: u32,
}

fn greeting_command(text: &str, date_format: &str) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!(
        "printf '%s\\n' {} \"$(date {})\"",
        quote(text),
        quote(&format!("+{date_format}")),
    )
}

impl Default for GreetingSettings {
    fn default() -> Self {
        Self {
            cmd: greeting_command("Welcome back!", "%F %R"),
            update: 1,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AnimationSettings {
    pub(crate) focus_ms: u32,
    pub(crate) alignment_ms: u32,
    pub(crate) selection_ms: u32,
    pub(crate) placeholder_fade_ms: u32,
}

impl Default for AnimationSettings {
    fn default() -> Self {
        Self {
            focus_ms: 140,
            alignment_ms: 120,
            selection_ms: 120,
            placeholder_fade_ms: 120,
        }
    }
}

impl Settings {
    pub(crate) fn default_config_toml() -> Result<String> {
        // TOML has no null value, so show usable examples for optional settings.
        let template = Self {
            session_dirs: Some(vec![
                "/usr/local/share/wayland-sessions".into(),
                "/usr/share/wayland-sessions".into(),
            ]),
            ..Self::default()
        };
        Ok(toml::to_string_pretty(&template)?)
    }

    fn parse(contents: &str) -> std::result::Result<Self, toml::de::Error> {
        let mut table = toml::from_str::<toml::Table>(contents)?;
        // Older configurations may still contain these unused settings.
        for key in ["drm_device", "shader_path", "shader_pass", "state"] {
            table.remove(key);
        }
        for (old, new) in [
            ("focus_animation_ms", "focus_ms"),
            ("alignment_animation_ms", "alignment_ms"),
        ] {
            if let Some(value) = table.remove(old) {
                let animation = table
                    .entry("animation")
                    .or_insert_with(|| toml::Value::Table(toml::Table::new()));
                if let Some(animation) = animation.as_table_mut() {
                    animation.entry(new).or_insert(value);
                }
            }
        }
        let legacy_date = table.remove("time_format");
        let legacy_greeting = table.get("greeting").and_then(toml::Value::as_str);
        if legacy_greeting.is_some() || (legacy_date.is_some() && !table.contains_key("greeting")) {
            let cmd = greeting_command(
                legacy_greeting.unwrap_or("Welcome back!"),
                legacy_date
                    .as_ref()
                    .and_then(toml::Value::as_str)
                    .unwrap_or("%F %R"),
            );
            table.insert(
                "greeting".into(),
                toml::Value::Table(
                    [("cmd".into(), toml::Value::String(cmd))]
                        .into_iter()
                        .collect(),
                ),
            );
        }
        table.try_into()
    }

    pub(crate) fn load() -> Result<Self> {
        match fs::read_to_string(CONFIG_PATH) {
            Ok(contents) => {
                Self::parse(&contents).map_err(|error| format!("{CONFIG_PATH}: {error}").into())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("{CONFIG_PATH}: {error}").into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_includes_optional_fields_and_keeps_other_defaults() -> Result<()> {
        let generated = Settings::default_config_toml()?;
        let mut template: Settings = toml::from_str(&generated)?;
        assert!(template.session_dirs.take().is_some());
        assert_eq!(template, Settings::default());
        Ok(())
    }

    #[test]
    fn old_config_keys_have_no_effect() -> Result<()> {
        let settings = Settings::parse(
            "shader_path = 'old.frag'\nshader_pass = 'old'\ndrm_device = '/dev/dri/card99'\nstate = '/old/state.json'",
        )?;
        assert_eq!(settings, Settings::default());
        assert!(Settings::parse("unknown_key = true").is_err());
        Ok(())
    }

    #[test]
    fn animation_table_overrides_legacy_values() -> Result<()> {
        let settings = Settings::parse(
            "focus_animation_ms = 180\nalignment_animation_ms = 240\n[animation]\nfocus_ms = 0\nplaceholder_fade_ms = 75",
        )?;
        assert_eq!(
            settings.animation,
            AnimationSettings {
                focus_ms: 0,
                alignment_ms: 240,
                placeholder_fade_ms: 75,
                ..AnimationSettings::default()
            },
        );
        assert!(Settings::parse("[animation]\nplaceholder_fade_ms = -1").is_err());
        Ok(())
    }

    #[test]
    fn a_partial_config_keeps_omitted_defaults() -> Result<()> {
        let settings = Settings::parse(
            "greeting = 'こんにちは'\nshow_startup_time = true\nsession_dirs = ['/usr/share/wayland-sessions']",
        )?;
        assert_eq!(
            settings,
            Settings {
                greeting: GreetingSettings {
                    cmd: greeting_command("こんにちは", "%F %R"),
                    update: 1
                },
                show_startup_time: true,
                session_dirs: Some(vec!["/usr/share/wayland-sessions".into()]),
                ..Settings::default()
            }
        );
        Ok(())
    }
}

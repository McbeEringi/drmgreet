use crate::Result;
use serde::{Deserialize, Serialize};
use std::{fs, io, num::NonZeroU16, path::PathBuf};

const CONFIG_PATH: &str = "/etc/drmgreet/config.toml";

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    pub(crate) display_padding: u16,
    pub(crate) default_session: String,
    pub(crate) font: String,
    pub(crate) session_dirs: Option<Vec<PathBuf>>,
    pub(crate) panel: Vec<PanelSettings>,
    pub(crate) animation: AnimationSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            display_padding: 16,
            default_session: "hyprland".into(),
            font: "monospace".into(),
            session_dirs: None,
            panel: vec![
                PanelSettings {
                    entry: vec![
                        Entry::Text(TextSettings::default()),
                        Entry::Session,
                        Entry::User,
                        Entry::Password,
                        Entry::Notice,
                    ],
                    ..PanelSettings::default()
                },
                PanelSettings {
                    position: "bottom left".into(),
                    width: NonZeroU16::new(180).unwrap(),
                    entry: vec![Entry::StartupTime],
                    ..PanelSettings::default()
                },
            ],
            animation: AnimationSettings::default(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(default, deny_unknown_fields)]
pub(crate) struct PanelSettings {
    pub(crate) position: String,
    pub(crate) width: NonZeroU16,
    pub(crate) padding: u16,
    pub(crate) gap: u16,
    pub(crate) radius: u16,
    pub(crate) margin: u16,
    pub(crate) entry: Vec<Entry>,
}

impl Default for PanelSettings {
    fn default() -> Self {
        Self {
            position: "center".into(),
            width: NonZeroU16::new(320).unwrap(),
            padding: 4,
            gap: 4,
            radius: 6,
            margin: 8,
            entry: Vec::new(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Entry {
    Text(TextSettings),
    Session,
    User,
    Password,
    Notice,
    StartupTime,
}

impl Entry {
    pub(crate) fn field(&self) -> Option<crate::form::Field> {
        use crate::form::Field;
        match self {
            Self::Text(_) | Self::Notice | Self::StartupTime => None,
            Self::Session => Some(Field::Session),
            Self::User => Some(Field::User),
            Self::Password => Some(Field::Password),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(default, deny_unknown_fields)]
pub(crate) struct TextSettings {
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

impl Default for TextSettings {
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
    pub(crate) notice_fade_ms: u32,
}

impl Default for AnimationSettings {
    fn default() -> Self {
        Self {
            focus_ms: 140,
            alignment_ms: 120,
            selection_ms: 120,
            placeholder_fade_ms: 120,
            notice_fade_ms: 120,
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

    pub(crate) fn parse(contents: &str) -> Result<Self> {
        let mut table = toml::from_str::<toml::Table>(contents)?;
        // Older configurations may still contain these unused settings.
        for key in [
            "drm_device",
            "shader_path",
            "shader_pass",
            "state",
            "show_startup_time",
        ] {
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
        let legacy_greeting = table.remove("greeting");
        let legacy_keys = [
            ("field_width", "width"),
            ("field_padding", "padding"),
            ("field_gap", "gap"),
            ("field_radius", "radius"),
            ("panel_padding", "margin"),
        ];
        let legacy_style: Vec<_> = legacy_keys
            .into_iter()
            .filter_map(|(old, new)| table.remove(old).map(|value| (new, value)))
            .collect();
        if !table.contains_key("panel")
            && (legacy_greeting.is_some() || legacy_date.is_some() || !legacy_style.is_empty())
        {
            let mut defaults = Self::default().panel.into_iter();
            let mut panel = toml::Value::try_from(defaults.next().expect("default main panel"))?;
            let panel_table = panel.as_table_mut().expect("serialized panel table");
            let mut text = match legacy_greeting {
                Some(toml::Value::Table(settings)) => settings,
                greeting => {
                    let cmd = greeting_command(
                        greeting
                            .as_ref()
                            .and_then(toml::Value::as_str)
                            .unwrap_or("Welcome back!"),
                        legacy_date
                            .as_ref()
                            .and_then(toml::Value::as_str)
                            .unwrap_or("%F %R"),
                    );
                    [("cmd".into(), toml::Value::String(cmd))]
                        .into_iter()
                        .collect()
                }
            };
            text.insert("type".into(), toml::Value::String("text".into()));
            panel_table
                .get_mut("entry")
                .and_then(toml::Value::as_array_mut)
                .expect("serialized entries")[0] = toml::Value::Table(text);
            for (key, value) in legacy_style {
                panel_table.insert(key.into(), value);
            }
            let panels = std::iter::once(Ok(panel))
                .chain(defaults.map(toml::Value::try_from))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            table.insert("panel".into(), toml::Value::Array(panels));
        }

        let settings: Self = table.try_into()?;
        if settings.panel.len() > 15 {
            return Err("at most 15 configured panels are supported".into());
        }
        let mut fields = [0; 3];
        for (index, panel) in settings.panel.iter().enumerate() {
            if crate::layout::Position::parse(&panel.position).is_none() {
                return Err(format!(
                    "panel {} has an invalid position: {}",
                    index + 1,
                    panel.position
                )
                .into());
            }
            if panel.entry.is_empty() || panel.entry.len() > 15 {
                return Err(format!("panel {} must have 1 to 15 entries", index + 1).into());
            }
            for entry in &panel.entry {
                if let Some(field) = entry.field() {
                    fields[field.row()] += 1;
                }
            }
        }
        if fields != [1; 3] {
            return Err("configure exactly one session, user and password entry".into());
        }
        Ok(settings)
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
        let mut template = Settings::parse(&generated)?;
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
            settings.session_dirs,
            Some(vec!["/usr/share/wayland-sessions".into()])
        );
        assert_eq!(
            settings.panel[0].entry[0],
            Entry::Text(TextSettings {
                cmd: greeting_command("こんにちは", "%F %R"),
                update: 1,
            })
        );
        Ok(())
    }
}

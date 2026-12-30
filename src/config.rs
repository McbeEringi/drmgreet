use crate::{text_template::Template, Result};
use kdl::{KdlDocument, KdlEntry, KdlNode, KdlValue};
use std::{
    collections::HashSet,
    fmt::Write,
    fs, io,
    num::NonZeroU16,
    path::{Path, PathBuf},
};

const CONFIG_PATH: &str = "/etc/drmgreet/config.kdl";

#[cfg_attr(test, derive(Debug, PartialEq))]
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
                    width: NonZeroU16::new(320),
                    entry: vec![
                        Entry::Text(TextSettings::default(), false),
                        Entry::Separator(1),
                        Entry::Session,
                        Entry::User,
                        Entry::Password,
                        Entry::Notice,
                    ],
                    ..PanelSettings::default()
                },
                PanelSettings {
                    position: "bottom left".into(),
                    width: NonZeroU16::new(180),
                    entry: vec![Entry::Text(TextSettings::startup_time(), false)],
                    ..PanelSettings::default()
                },
                PanelSettings {
                    position: "top left".into(),
                    align: Align::Left,
                    entry: vec![Entry::Text(TextSettings::template("${log}"), true)],
                    ..PanelSettings::default()
                },
            ],
            animation: AnimationSettings::default(),
        }
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) enum Align {
    Left,
    Center,
    Right,
}

impl Align {
    pub(crate) fn offset(self, free: i32) -> i32 {
        match self {
            Self::Left => 0,
            Self::Center => free / 2,
            Self::Right => free,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct PanelSettings {
    pub(crate) position: String,
    pub(crate) align: Align,
    pub(crate) width: Option<NonZeroU16>,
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
            align: Align::Center,
            width: None,
            padding: 4,
            gap: 4,
            radius: 6,
            margin: 8,
            entry: Vec::new(),
        }
    }
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) enum Entry {
    Text(TextSettings, bool),
    Session,
    User,
    Password,
    Notice,
    Separator(u16),
}

impl Entry {
    pub(crate) fn field(&self) -> Option<crate::form::Field> {
        use crate::form::Field;
        match self {
            Self::Text(..) | Self::Notice | Self::Separator(_) => None,
            Self::Session => Some(Field::Session),
            Self::User => Some(Field::User),
            Self::Password => Some(Field::Password),
        }
    }
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) enum TextSettings {
    Literal(String),
    Template(Template),
    Command { cmd: String, update: u32 },
}

impl TextSettings {
    fn template(source: &str) -> Self {
        Self::Template(Template::parse(source.into()).expect("valid built-in text template"))
    }

    fn startup_time() -> Self {
        Self::template("Startup: ${startup_time} ms")
    }

    fn parse(node: &KdlNode) -> Result<(Self, bool)> {
        if node.children().is_some() {
            return Err(invalid(node, "text without child nodes"));
        }
        let (literal, entries) = match node.entries().split_first() {
            Some((entry, rest)) if entry.name().is_none() => {
                (Some(string(node, entry.value())?), rest)
            }
            _ => (None, node.entries()),
        };
        let mut cmd = None;
        let mut template = None;
        let mut update = None;
        let mut wrap = false;
        for (key, value) in properties(node, entries)? {
            match key {
                "cmd" => cmd = Some(string(node, value)?),
                "template" => template = Some(string(node, value)?),
                "update" => update = Some(unsigned(node, value)?),
                "wrap" => {
                    wrap = value
                        .as_bool()
                        .ok_or_else(|| invalid(node, "wrap=#true or wrap=#false"))?
                }
                _ => return Err(format!("text: unknown property {key}").into()),
            }
        }
        let text = match (literal, cmd, template, update) {
            (Some(text), None, None, None) => Self::Literal(text),
            (None, Some(cmd), None, update) => Self::Command {
                cmd,
                update: update.unwrap_or(1),
            },
            (None, None, Some(template), None) => Self::Template(Template::parse(template)?),
            (None, None, Some(_), Some(_)) => return Err("text: update requires cmd".into()),
            _ => {
                return Err(invalid(
                    node,
                    "exactly one string argument, template, or cmd",
                ))
            }
        };
        Ok((text, wrap))
    }
}

impl Default for TextSettings {
    fn default() -> Self {
        Self::template("Welcome back!\n${date:%F %R}")
    }
}

#[cfg_attr(test, derive(Debug, PartialEq))]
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

fn invalid(node: &KdlNode, expected: &str) -> Box<dyn std::error::Error> {
    format!("{}: expected {expected}", node.name().value()).into()
}

fn string(node: &KdlNode, value: &KdlValue) -> Result<String> {
    value
        .as_string()
        .map(str::to_owned)
        .ok_or_else(|| invalid(node, "a string"))
}

fn unsigned<T: TryFrom<i128>>(node: &KdlNode, value: &KdlValue) -> Result<T> {
    value
        .as_integer()
        .and_then(|value| T::try_from(value).ok())
        .ok_or_else(|| invalid(node, "an unsigned integer in range"))
}

fn args(node: &KdlNode) -> Result<impl Iterator<Item = &KdlValue>> {
    if node.children().is_some() || node.entries().iter().any(|entry| entry.name().is_some()) {
        return Err(invalid(node, "positional arguments only"));
    }
    Ok(node.entries().iter().map(|entry| entry.value()))
}

fn argument(node: &KdlNode) -> Result<&KdlValue> {
    let mut args = args(node)?;
    match (args.next(), args.next()) {
        (Some(value), None) => Ok(value),
        _ => Err(invalid(node, "one argument")),
    }
}

fn properties<'a>(node: &KdlNode, entries: &'a [KdlEntry]) -> Result<Vec<(&'a str, &'a KdlValue)>> {
    let mut seen = HashSet::new();
    entries
        .iter()
        .map(|entry| {
            let name = entry
                .name()
                .ok_or_else(|| invalid(node, "named properties"))?
                .value();
            if !seen.insert(name) {
                return Err(format!("{}: duplicate property {name}", node.name().value()).into());
            }
            Ok((name, entry.value()))
        })
        .collect()
}

impl Entry {
    fn parse(node: &KdlNode) -> Result<Self> {
        if node.name().value() == "text" {
            return TextSettings::parse(node).map(|(text, wrap)| Self::Text(text, wrap));
        }
        if node.name().value() == "separator" {
            if node.children().is_some() {
                return Err(invalid(node, "separator without child nodes"));
            }
            let mut thickness = 1;
            for (key, value) in properties(node, node.entries())? {
                if key != "thickness" {
                    return Err(format!("separator: unknown property {key}").into());
                }
                thickness = unsigned(node, value)?;
                if thickness == 0 {
                    return Err(invalid(node, "a nonzero thickness"));
                }
            }
            return Ok(Self::Separator(thickness));
        }
        if args(node)?.next().is_some() {
            return Err(invalid(node, "no arguments"));
        }
        Ok(match node.name().value() {
            "session" => Self::Session,
            "user" => Self::User,
            "password" => Self::Password,
            "notice" => Self::Notice,
            "startup-time" => Self::Text(TextSettings::startup_time(), false),
            name => return Err(format!("panel: unknown entry {name}").into()),
        })
    }
}

impl PanelSettings {
    fn parse(node: &KdlNode) -> Result<Self> {
        let mut panel = Self::default();
        for (key, value) in properties(node, node.entries())? {
            match key {
                "position" => panel.position = string(node, value)?,
                "align" => {
                    panel.align = match value.as_string() {
                        Some("left") => Align::Left,
                        Some("center") => Align::Center,
                        Some("right") => Align::Right,
                        _ => return Err(invalid(node, "align=left, align=center, or align=right")),
                    }
                }
                "width" => {
                    panel.width = if *value == KdlValue::Null {
                        None
                    } else {
                        Some(
                            NonZeroU16::new(unsigned(node, value)?)
                                .ok_or_else(|| invalid(node, "a nonzero width or #null"))?,
                        )
                    }
                }
                "padding" => panel.padding = unsigned(node, value)?,
                "gap" => panel.gap = unsigned(node, value)?,
                "radius" => panel.radius = unsigned(node, value)?,
                "margin" => panel.margin = unsigned(node, value)?,
                _ => return Err(format!("panel: unknown property {key}").into()),
            }
        }
        if let Some(children) = node.children() {
            panel.entry = children
                .nodes()
                .iter()
                .map(Entry::parse)
                .collect::<Result<_>>()?;
        }
        Ok(panel)
    }
}

impl AnimationSettings {
    fn parse(node: &KdlNode) -> Result<Self> {
        if !node.entries().is_empty() {
            return Err(invalid(node, "a block of animation settings"));
        }
        let mut animation = Self::default();
        let mut seen = HashSet::new();
        let children = node
            .children()
            .ok_or_else(|| invalid(node, "an animation block"))?;
        for child in children.nodes() {
            let key = child.name().value();
            if !seen.insert(key) {
                return Err(format!("animation: duplicate setting {key}").into());
            }
            let value = unsigned(child, argument(child)?)?;
            match key {
                "focus-ms" => animation.focus_ms = value,
                "alignment-ms" => animation.alignment_ms = value,
                "selection-ms" => animation.selection_ms = value,
                "placeholder-fade-ms" => animation.placeholder_fade_ms = value,
                "notice-fade-ms" => animation.notice_fade_ms = value,
                _ => return Err(format!("animation: unknown setting {key}").into()),
            }
        }
        Ok(animation)
    }
}

impl Settings {
    pub(crate) fn default_config_kdl() -> Result<String> {
        let settings = Self::default();
        let mut output = String::new();
        writeln!(output, "display-padding {}", settings.display_padding)?;
        writeln!(
            output,
            "default-session {}",
            KdlValue::String(settings.default_session)
        )?;
        writeln!(output, "font {}", KdlValue::String(settings.font))?;
        writeln!(
            output,
            "session-dirs \"/usr/local/share/wayland-sessions\" \"/usr/share/wayland-sessions\""
        )?;
        for panel in settings.panel {
            writeln!(
                output,
                "\npanel position={} align={} width={} padding={} gap={} radius={} margin={} {{",
                KdlValue::String(panel.position),
                panel.align.name(),
                panel
                    .width
                    .map_or(KdlValue::Null, |width| KdlValue::Integer(
                        width.get().into()
                    )),
                panel.padding,
                panel.gap,
                panel.radius,
                panel.margin
            )?;
            for entry in panel.entry {
                match entry {
                    Entry::Text(text, wrap) => {
                        let wrap = if wrap { " wrap=#true" } else { "" };
                        match text {
                            TextSettings::Literal(text) => {
                                writeln!(output, "    text {}{wrap}", KdlValue::String(text))?
                            }
                            TextSettings::Template(template) => writeln!(
                                output,
                                "    text template={}{wrap}",
                                KdlValue::String(template.source)
                            )?,
                            TextSettings::Command { cmd, update } => writeln!(
                                output,
                                "    text cmd={} update={update}{wrap}",
                                KdlValue::String(cmd)
                            )?,
                        }
                    }
                    Entry::Session => writeln!(output, "    session")?,
                    Entry::User => writeln!(output, "    user")?,
                    Entry::Password => writeln!(output, "    password")?,
                    Entry::Notice => writeln!(output, "    notice")?,
                    Entry::Separator(1) => writeln!(output, "    separator")?,
                    Entry::Separator(thickness) => {
                        writeln!(output, "    separator thickness={thickness}")?
                    }
                }
            }
            writeln!(output, "}}")?;
        }
        let animation = settings.animation;
        writeln!(output, "\nanimation {{")?;
        for (key, value) in [
            ("focus-ms", animation.focus_ms),
            ("alignment-ms", animation.alignment_ms),
            ("selection-ms", animation.selection_ms),
            ("placeholder-fade-ms", animation.placeholder_fade_ms),
            ("notice-fade-ms", animation.notice_fade_ms),
        ] {
            writeln!(output, "    {key} {value}")?;
        }
        writeln!(output, "}}")?;
        Ok(output)
    }

    pub(crate) fn parse(contents: &str) -> Result<Self> {
        let document = contents.parse::<KdlDocument>().map_err(|error| {
            if let Some(diagnostic) = error.diagnostics.first() {
                let line = contents
                    .bytes()
                    .take(diagnostic.span.offset())
                    .filter(|byte| *byte == b'\n')
                    .count()
                    + 1;
                let message = diagnostic
                    .message
                    .as_deref()
                    .or(diagnostic.label.as_deref())
                    .unwrap_or("invalid KDL syntax");
                format!("line {line}: {message}")
            } else {
                error.to_string()
            }
        })?;
        let mut settings = Self::default();
        let mut panels = Vec::new();
        let mut seen = HashSet::new();
        for node in document.nodes() {
            let key = node.name().value();
            if key != "panel" && !seen.insert(key) {
                return Err(format!("duplicate setting {key}").into());
            }
            match key {
                "display-padding" => settings.display_padding = unsigned(node, argument(node)?)?,
                "default-session" => settings.default_session = string(node, argument(node)?)?,
                "font" => settings.font = string(node, argument(node)?)?,
                "session-dirs" => {
                    settings.session_dirs = Some(
                        args(node)?
                            .map(|value| string(node, value).map(PathBuf::from))
                            .collect::<Result<_>>()?,
                    );
                }
                "panel" => panels.push(PanelSettings::parse(node)?),
                "animation" => settings.animation = AnimationSettings::parse(node)?,
                _ => return Err(format!("unknown setting {key}").into()),
            }
        }
        if !panels.is_empty() {
            settings.panel = panels;
        }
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

    pub(crate) fn load() -> Self {
        Self::load_from(Path::new(CONFIG_PATH))
    }

    pub(crate) fn load_from(path: &Path) -> Self {
        let result = match fs::read_to_string(path) {
            Ok(contents) => Self::parse(&contents),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::default(),
            Err(error) => Err(error.into()),
        };
        match result {
            Ok(settings) => settings,
            Err(error) => {
                crate::ui_log::report(format!(
                    "drmgreet: config {}: {error}; using the built-in configuration",
                    path.display()
                ));
                Self::default()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_config_is_reported_and_defaults_are_used() -> Result<()> {
        let directory =
            std::env::temp_dir().join(format!("drmgreet-config-{}", std::process::id()));
        fs::create_dir(&directory)?;
        let path = directory.join("config.kdl");
        assert_eq!(Settings::load_from(&path), Settings::default());
        assert!(crate::ui_log::take().is_empty());

        fs::write(&path, "font \"custom\"\nunknown-setting 1\n")?;
        let settings = Settings::load_from(&path);
        fs::remove_file(&path)?;
        fs::remove_dir(&directory)?;

        assert_eq!(settings, Settings::default());
        let log = crate::ui_log::take();
        assert!(log.contains(path.to_str().unwrap()));
        assert!(log.contains("unknown setting unknown-setting"));
        assert!(log.contains("using the built-in configuration"));
        Ok(())
    }

    #[test]
    fn template_includes_optional_fields_and_keeps_other_defaults() -> Result<()> {
        let generated = Settings::default_config_kdl()?;
        assert!(generated.contains("text template=\"Startup: ${startup_time} ms\""));
        let mut template = Settings::parse(&generated)?;
        assert!(template.session_dirs.take().is_some());
        assert_eq!(template, Settings::default());
        Ok(())
    }

    #[test]
    fn partial_config_keeps_omitted_defaults() -> Result<()> {
        let settings = Settings::parse(
            r#"
font "Noto Sans Mono"
session-dirs "/usr/share/wayland-sessions"
animation {
    focus-ms 0
    placeholder-fade-ms 75
}
"#,
        )?;
        assert_eq!(settings.font, "Noto Sans Mono");
        assert_eq!(
            settings.session_dirs,
            Some(vec!["/usr/share/wayland-sessions".into()])
        );
        assert_eq!(settings.panel, Settings::default().panel);
        assert_eq!(
            settings.animation,
            AnimationSettings {
                focus_ms: 0,
                placeholder_fade_ms: 75,
                ..AnimationSettings::default()
            }
        );
        Ok(())
    }

    #[test]
    fn text_selects_one_source_and_only_commands_take_update() -> Result<()> {
        let parse = |source: &str| {
            let document = source.parse::<KdlDocument>()?;
            TextSettings::parse(&document.nodes()[0])
        };
        assert_eq!(
            parse(r#"text "$HOME""#)?,
            (TextSettings::Literal("$HOME".into()), false)
        );
        assert_eq!(
            parse(r#"text cmd="hostname" update=0"#)?,
            (
                TextSettings::Command {
                    cmd: "hostname".into(),
                    update: 0
                },
                false
            ),
        );
        assert_eq!(
            parse(r#"text "fixed" wrap=#true"#)?,
            (TextSettings::Literal("fixed".into()), true)
        );
        assert!(parse(r#"text template="${log}" wrap=#true"#)?.1);
        assert!(parse(r#"text cmd="hostname" wrap=#true"#)?.1);
        for invalid in [
            r#"text "fixed" wrap="true""#,
            r#"text "fixed" update=1"#,
            r#"text template="${date:%F}" update=1"#,
            r#"text template="${startup_time}" cmd="hostname""#,
            r#"text template="${unknown}""#,
        ] {
            assert!(parse(invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn panel_alignment_defaults_to_center_and_accepts_all_sides() -> Result<()> {
        let settings = Settings::parse(
            "panel { session; user; password; }\npanel align=left { text \"left\"; }\npanel align=right { text \"right\"; }",
        )?;
        assert_eq!(settings.panel[0].align, Align::Center);
        assert_eq!(settings.panel[1].align.offset(11), 0);
        assert_eq!(settings.panel[0].align.offset(11), 5);
        assert_eq!(settings.panel[2].align.offset(11), 11);
        assert_eq!(Settings::default().panel[2].align, Align::Left);
        Ok(())
    }

    #[test]
    fn rejects_invalid_settings() {
        for invalid in [
            "font = 'old TOML'",
            "unknown 1",
            "display-padding -1",
            "font 3",
            "font \"one\"\nfont \"two\"",
            "panel width=0 {}",
            "panel align=justify {}",
            "panel { startup-time; }",
            "animation { notice-fade-ms -1; }",
        ] {
            assert!(Settings::parse(invalid).is_err(), "accepted {invalid}");
        }
    }
}

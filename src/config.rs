use crate::Result;
use crate::{
    battery::{BatterySettings, Status},
    input::keybinds::{Action, Key, Keybinds},
    ui::text::template::Template,
};
use kdl::{KdlDocument, KdlEntry, KdlNode, KdlValue};
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    num::NonZeroU16,
    path::{Path, PathBuf},
};
use unicode_width::UnicodeWidthChar;

pub(crate) const DEFAULT_CONFIG: &str = include_str!("default.kdl");

const CONFIG_PATH: &str = "/etc/drmgreet/config.kdl";

#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct KeyboardSettings {
    pub(crate) layout: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) variant: Option<String>,
    pub(crate) options: Option<String>,
}

impl KeyboardSettings {
    fn parse(node: &KdlNode) -> Result<Self> {
        if node.children().is_some() {
            return Err(invalid(node, "keyboard properties"));
        }
        let mut settings = Self::default();
        for (name, value) in properties(node, node.entries())? {
            let target = match name {
                "layout" => &mut settings.layout,
                "model" => &mut settings.model,
                "variant" => &mut settings.variant,
                "options" => &mut settings.options,
                _ => return Err(format!("keyboard: unknown property {name}").into()),
            };
            let value = string(node, value)?;
            if value.contains('\0') {
                return Err(format!("keyboard: {name} contains a NUL byte").into());
            }
            *target = Some(value);
        }
        Ok(settings)
    }
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct Settings {
    pub(crate) display_padding: u16,
    pub(crate) idle_display_off: u32,
    pub(crate) font: String,
    pub(crate) password_mask: Vec<char>,
    pub(crate) battery: BatterySettings,
    pub(crate) capture: CaptureSettings,
    pub(crate) keybinds: Keybinds,
    pub(crate) keyboard: KeyboardSettings,
    pub(crate) session_dirs: Option<Vec<PathBuf>>,
    pub(crate) panel: Vec<PanelSettings>,
    pub(crate) commands: BTreeMap<String, CommandSpec>,
    pub(crate) animation: AnimationSettings,
}

impl Default for Settings {
    fn default() -> Self {
        let defaults = Self {
            display_padding: 16,
            idle_display_off: 0,
            font: "monospace".into(),
            password_mask: Vec::new(),
            battery: BatterySettings::default(),
            capture: CaptureSettings::default(),
            keybinds: Keybinds::default(),
            keyboard: KeyboardSettings::default(),
            session_dirs: None,
            panel: Vec::new(),
            commands: BTreeMap::new(),
            animation: AnimationSettings::default(),
        };
        Self::parse_over(DEFAULT_CONFIG, defaults).expect("valid built-in configuration")
    }
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct CaptureSettings {
    pub(crate) path: String,
    pub(crate) notice: String,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            path: "/tmp/drmgreet-{}.png".into(),
            notice: "{} captured!".into(),
        }
    }
}

impl CaptureSettings {
    fn parse(node: &KdlNode, mut settings: Self) -> Result<Self> {
        if node.children().is_some() {
            return Err(invalid(node, "capture without child nodes"));
        }
        for (name, value) in properties(node, node.entries())? {
            match name {
                "path" => {
                    settings.path = string(node, value)?;
                    if settings.path.is_empty() {
                        return Err(invalid(node, "a nonempty capture path"));
                    }
                }
                "notice" => settings.notice = string(node, value)?,
                _ => return Err(format!("capture: unknown property {name}").into()),
            }
        }
        Ok(settings)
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
    Text(Template, bool, Option<Template>),
    Session,
    User,
    Password,
    Notice {
        placeholder: String,
        verifying: Option<String>,
    },
    Separator(u16),
}

impl Entry {
    pub(crate) fn field(&self) -> Option<crate::login::form::Field> {
        use crate::login::form::Field;
        match self {
            Self::Text(..) | Self::Notice { .. } | Self::Separator(_) => None,
            Self::Session => Some(Field::Session),
            Self::User => Some(Field::User),
            Self::Password => Some(Field::Password),
        }
    }
}

fn startup_time_template() -> Template {
    Template::parse("Startup: ${startup_time} ms").expect("valid built-in text template")
}

fn parse_text(node: &KdlNode) -> Result<(Template, bool, Option<Template>)> {
    if node.children().is_some() {
        return Err(invalid(node, "text without child nodes"));
    }
    let (literal, entries) = match node.entries().split_first() {
        Some((entry, rest)) if entry.name().is_none() => (string(node, entry.value())?, rest),
        _ => return Err(invalid(node, "text with one template string")),
    };
    let mut wrap = false;
    let mut visible_if = None;
    for (key, value) in properties(node, entries)? {
        match key {
            "visible-if" => visible_if = Some(Template::parse(&string(node, value)?)?),
            "wrap" => {
                wrap = value
                    .as_bool()
                    .ok_or_else(|| invalid(node, "wrap=#true or wrap=#false"))?
            }
            _ => return Err(format!("text: unknown property {key}").into()),
        }
    }
    Ok((Template::parse(&literal)?, wrap, visible_if))
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct AnimationSettings {
    pub(crate) focus_ms: u32,
    pub(crate) alignment_ms: u32,
    pub(crate) selection_ms: u32,
    pub(crate) placeholder_fade_ms: u32,
    pub(crate) notice_fade_ms: u32,
    pub(crate) image_fade_ms: u32,
}

impl Default for AnimationSettings {
    fn default() -> Self {
        Self {
            focus_ms: 140,
            alignment_ms: 120,
            selection_ms: 120,
            placeholder_fade_ms: 120,
            notice_fade_ms: 120,
            image_fade_ms: 250,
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
            return parse_text(node)
                .map(|(text, wrap, visible_if)| Self::Text(text, wrap, visible_if));
        }
        if node.name().value() == "notice" {
            if node.children().is_some() {
                return Err(invalid(node, "notice without child nodes"));
            }
            let mut placeholder = String::new();
            let mut verifying = None;
            for (key, value) in properties(node, node.entries())? {
                match key {
                    "placeholder" => placeholder = string(node, value)?,
                    "verifying" => verifying = Some(string(node, value)?),
                    _ => return Err(format!("notice: unknown property {key}").into()),
                }
            }
            return Ok(Self::Notice {
                placeholder,
                verifying,
            });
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
            "startup-time" => Self::Text(startup_time_template(), false, None),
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
    fn parse(node: &KdlNode, mut animation: Self) -> Result<Self> {
        if !node.entries().is_empty() {
            return Err(invalid(node, "a block of animation settings"));
        }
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
                "image-fade-ms" => animation.image_fade_ms = value,
                _ => return Err(format!("animation: unknown setting {key}").into()),
            }
        }
        Ok(animation)
    }
}

fn expand_glyph_pattern(pattern: &str, setting: &str) -> Result<Vec<char>> {
    let chars: Vec<_> = pattern.chars().collect();
    let mut candidates = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let first = chars[index];
        let last = match chars.get(index + 1..) {
            Some(['-', last, ..]) if first != '-' && *last != '-' => {
                index += 3;
                *last
            }
            _ if first != '-' || index == 0 || index + 1 == chars.len() => {
                index += 1;
                first
            }
            _ => return Err(format!("{setting}: put a literal hyphen first or last").into()),
        };
        if first > last {
            return Err(format!("{setting}: descending range {first}-{last}").into());
        }
        for code in u32::from(first)..=u32::from(last) {
            let Some(ch) = char::from_u32(code).filter(|ch| {
                !ch.is_whitespace() && UnicodeWidthChar::width(*ch).is_some_and(|width| width > 0)
            }) else {
                return Err(format!("{setting}: invalid display character U+{code:04X}").into());
            };
            candidates.push(ch);
        }
    }
    Ok(candidates)
}

fn parse_keybinds(node: &KdlNode, bindings: &mut Keybinds) -> Result<()> {
    let children = node
        .children()
        .filter(|_| node.entries().is_empty())
        .ok_or_else(|| invalid(node, "a keybinds block"))?;
    let mut actions = HashSet::new();
    let mut overrides = Vec::new();
    for child in children.nodes() {
        let name = child.name().value();
        let action =
            Action::named(name).ok_or_else(|| format!("keybinds: unknown action {name}"))?;
        if !actions.insert(action.clone()) {
            return Err(format!("keybinds: duplicate action {name}").into());
        }
        for value in args(child)? {
            let binding = string(child, value)?;
            let key = Key::parse(&binding)
                .ok_or_else(|| format!("keybinds: invalid key {binding:?} for {name}"))?;
            overrides.push((key, action.clone(), binding));
        }
    }
    bindings.replace(&actions, overrides)
}

fn parse_battery(node: &KdlNode) -> Result<BatterySettings> {
    let children = node
        .children()
        .filter(|_| node.entries().is_empty())
        .ok_or_else(|| invalid(node, "a battery block"))?;
    let mut settings = BatterySettings::default();
    let mut seen = HashSet::new();
    for child in children.nodes() {
        let key = child.name().value();
        if !seen.insert(key) {
            return Err(format!("battery: duplicate setting {key}").into());
        }
        match key {
            "device" => {
                let name = string(child, argument(child)?)?;
                if !matches!(
                    Path::new(&name).components().next(),
                    Some(std::path::Component::Normal(_))
                ) || name.contains('/')
                    || name.contains('\0')
                {
                    return Err(invalid(child, "a power supply name such as BAT1"));
                }
                settings.device = Some(name);
            }
            "state" if child.children().is_none() => {
                for (name, value) in properties(child, child.entries())? {
                    let state = Status::named(name)
                        .ok_or_else(|| format!("battery: unknown state {name}"))?;
                    settings.state[state as usize] = string(child, value)?;
                }
            }
            "glyph" if child.children().is_none() => {
                settings.glyph = match child.entries() {
                    [entry] if entry.name().is_some_and(|name| name.value() == "pattern") => {
                        let pattern = string(child, entry.value())?;
                        expand_glyph_pattern(&pattern, "battery glyph pattern")?
                            .into_iter()
                            .map(|ch| ch.to_string())
                            .collect()
                    }
                    entries if entries.iter().any(|entry| entry.name().is_some()) => {
                        return Err(invalid(
                            child,
                            "positional glyphs or a single pattern property",
                        ));
                    }
                    _ => args(child)?
                        .map(|value| string(child, value))
                        .collect::<Result<_>>()?,
                };
            }
            _ => return Err(format!("battery: invalid setting {key}").into()),
        }
    }
    Ok(settings)
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct CommandSpec {
    pub(crate) script: String,
    pub(crate) interval: Option<u32>,
    pub(crate) confirm: Option<CommandConfirm>,
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct CommandConfirm {
    pub(crate) seconds: u32,
    pub(crate) prompt: String,
}

fn parse_command_confirm(node: &KdlNode) -> Result<CommandConfirm> {
    if node.children().is_some() {
        return Err(invalid(node, "confirm [SECONDS] [prompt=TEXT]"));
    }
    let (seconds, entries) = match node.entries().split_first() {
        Some((entry, rest)) if entry.name().is_none() => (unsigned(node, entry.value())?, rest),
        _ => (1, node.entries()),
    };
    if seconds == 0 {
        return Err(invalid(node, "a positive timeout in seconds"));
    }
    let prompt = match properties(node, entries)?.as_slice() {
        [] => "Press again to continue...".into(),
        [("prompt", value)] => string(node, value)?,
        _ => return Err(invalid(node, "optional prompt=TEXT property")),
    };
    Ok(CommandConfirm { seconds, prompt })
}

fn parse_command(node: &KdlNode) -> Result<(String, CommandSpec)> {
    let Some((id, entries)) = node
        .entries()
        .split_first()
        .filter(|(id, _)| id.name().is_none())
    else {
        return Err(invalid(node, "cmd ID update=SECONDS { script COMMAND; }"));
    };
    let id = string(node, id.value())?;
    if id.is_empty()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(invalid(
            node,
            "command ID with ASCII letters, digits, hyphens, or underscores",
        ));
    }
    let interval = match properties(node, entries)?.as_slice() {
        [] => None,
        [("update", value)] => Some(unsigned(node, value)?),
        _ => return Err(invalid(node, "optional update=SECONDS property")),
    };
    let children = node
        .children()
        .ok_or_else(|| invalid(node, "a command block"))?;
    let mut script = None;
    let mut confirm = None;
    for child in children.nodes() {
        match child.name().value() {
            "script" if script.is_none() => script = Some(string(child, argument(child)?)?),
            "confirm" if confirm.is_none() => {
                confirm = Some(parse_command_confirm(child)?);
            }
            _ => return Err(invalid(child, "one script and at most one confirm node")),
        }
    }
    let script = script.ok_or_else(|| invalid(node, "a script node"))?;
    if script.trim().is_empty() || script.contains('\0') {
        return Err(invalid(node, "a nonempty shell command without NUL bytes"));
    }
    Ok((
        id,
        CommandSpec {
            script,
            interval,
            confirm,
        },
    ))
}

impl Settings {
    pub(crate) fn parse(contents: &str) -> Result<Self> {
        Self::parse_over(contents, Self::default())
    }

    fn parse_over(contents: &str, mut settings: Self) -> Result<Self> {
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
        let mut panels = Vec::new();
        let mut command_ids = HashSet::new();
        let mut seen = HashSet::new();
        for node in document.nodes() {
            let key = node.name().value();
            if !matches!(key, "panel" | "cmd") && !seen.insert(key) {
                return Err(format!("duplicate setting {key}").into());
            }
            match key {
                "display-padding" => settings.display_padding = unsigned(node, argument(node)?)?,
                "idle-display-off" => settings.idle_display_off = unsigned(node, argument(node)?)?,
                // Ignore the obsolete setting so older configuration files still load.
                "default-session" => {
                    argument(node)?;
                }
                "font" => settings.font = string(node, argument(node)?)?,
                "password-mask" => {
                    let pattern = string(node, argument(node)?)?;
                    let mut candidates = expand_glyph_pattern(&pattern, "password-mask")?;
                    let mut seen = HashSet::new();
                    candidates.retain(|ch| seen.insert(*ch));
                    settings.password_mask = candidates;
                }
                "battery" => settings.battery = parse_battery(node)?,
                "capture" => settings.capture = CaptureSettings::parse(node, settings.capture)?,
                "keyboard" => settings.keyboard = KeyboardSettings::parse(node)?,
                "keybinds" => parse_keybinds(node, &mut settings.keybinds)?,
                "session-dirs" => {
                    settings.session_dirs = Some(
                        args(node)?
                            .map(|value| string(node, value).map(PathBuf::from))
                            .collect::<Result<_>>()?,
                    );
                }
                "panel" => panels.push(PanelSettings::parse(node)?),
                "cmd" => {
                    let (id, command) = parse_command(node)?;
                    if !command_ids.insert(id.clone()) {
                        return Err(format!("duplicate command ID {id:?}").into());
                    }
                    settings.commands.insert(id, command);
                }

                "animation" => {
                    settings.animation = AnimationSettings::parse(node, settings.animation)?
                }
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
            if crate::ui::layout::Position::parse(&panel.position).is_none() {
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
        for id in settings.command_ids() {
            if !settings.commands.contains_key(id) {
                return Err(format!("undefined command template reference cmd.{id}").into());
            }
        }
        Ok(settings)
    }

    pub(crate) fn command_ids(&self) -> impl Iterator<Item = &str> {
        self.panel
            .iter()
            .flat_map(|panel| &panel.entry)
            .filter_map(|entry| match entry {
                Entry::Text(body, _, condition) => Some(
                    body.command_ids()
                        .chain(condition.iter().flat_map(Template::command_ids)),
                ),
                _ => None,
            })
            .flatten()
            .chain(self.keybinds.command_ids())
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
                crate::ui::log::report(format!(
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
    fn capture_config_uses_print_and_allows_overrides() -> Result<()> {
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
        let settings = Settings::parse(r#"capture path="/tmp/demo-{}.png""#)?;
        assert_eq!(settings.capture.path, "/tmp/demo-{}.png");
        assert_eq!(settings.capture.notice, "{} captured!");
        let key = KeyEvent::new(KeyCode::PrintScreen, KeyModifiers::NONE);
        assert_eq!(settings.keybinds.action(key), Some(Action::Capture));
        let repeat = KeyEvent::new_with_kind(
            KeyCode::PrintScreen,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        );
        assert_eq!(settings.keybinds.action(repeat), None);
        let f12 = KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE);
        assert_eq!(settings.keybinds.action(f12), None);
        let overridden = Settings::parse(r#"keybinds { capture "F12"; }"#)?;
        assert_eq!(overridden.keybinds.action(key), None);
        assert_eq!(overridden.keybinds.action(f12), Some(Action::Capture));
        Ok(())
    }

    #[test]
    fn battery_glyph_patterns_preserve_order_and_repeated_stages() -> Result<()> {
        let settings = Settings::parse(r#"battery { glyph pattern="○○▁-█"; }"#)?;
        assert_eq!(
            settings.battery.glyph,
            ["○", "○", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"]
        );
        assert_eq!(settings.battery.glyph(0), Some("○"));
        assert_eq!(settings.battery.glyph(100), Some("█"));

        let settings = Settings::parse(r#"battery { glyph "LOW" "FULL"; }"#)?;
        assert_eq!(settings.battery.glyph, ["LOW", "FULL"]);
        for node in [r#"glyph "LOW" pattern="a-z""#, r#"glyph pattern="z-a""#] {
            assert!(Settings::parse(&format!("battery {{ {node}; }}")).is_err());
        }
        Ok(())
    }

    #[test]
    fn battery_config_accepts_a_device_name_and_a_conditional_entry() -> Result<()> {
        let settings = Settings::parse(
            r#"battery { device "BAT1"; state charging="on" fully-charged="full"; glyph "low" "high"; }
panel {
    session
    user
    password
    text "${battery.state}" visible-if="${battery.percentage}"
}"#,
        )?;
        assert_eq!(settings.battery.device.as_deref(), Some("BAT1"));
        assert_eq!(settings.battery.state[Status::Full as usize], "full");
        assert_eq!(settings.battery.glyph(50), Some("high"));
        assert!(matches!(
            &settings.panel[0].entry[3],
            Entry::Text(template, false, Some(condition))
                if template.uses_battery() && condition.uses_battery()
        ));
        for legacy in ["full", "not-charging"] {
            assert!(Settings::parse(&format!(r#"battery {{ state {legacy}="old"; }}"#)).is_err());
        }
        assert!(Settings::parse(r#"battery { device "../BAT1"; }"#).is_err());
        Ok(())
    }

    #[test]
    fn keybinds_override_actions_and_suppress_confirm_repeats() {
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

        let settings = Settings::parse(
            r#"keybinds {
                confirm "F3" "Alt+x"
                focus-session
                focus-user "Ctrl+u"
                focus-password "Ctrl+p"
                focus-next "Enter"
            }"#,
        )
        .unwrap();
        let action = |code, modifiers| settings.keybinds.action(KeyEvent::new(code, modifiers));
        let none = KeyModifiers::NONE;
        assert_eq!(action(KeyCode::F(3), none), Some(Action::Confirm));
        assert_eq!(action(KeyCode::Enter, none), Some(Action::FocusNext));
        assert_eq!(action(KeyCode::Tab, none), None);
        assert_eq!(action(KeyCode::Down, none), None);
        assert_eq!(action(KeyCode::Char('s'), KeyModifiers::CONTROL), None);
        assert_eq!(
            action(KeyCode::Char('u'), KeyModifiers::CONTROL),
            Some(Action::FocusUser)
        );
        assert_eq!(
            action(KeyCode::Char('p'), KeyModifiers::CONTROL),
            Some(Action::FocusPassword)
        );
        assert_eq!(action(KeyCode::BackTab, none), Some(Action::FocusPrev));
        assert_eq!(
            action(KeyCode::Tab, KeyModifiers::SHIFT),
            Some(Action::FocusPrev)
        );
        assert_eq!(action(KeyCode::Char('X'), none), Some(Action::Insert('X')));
        assert_eq!(
            action(KeyCode::Char('x'), KeyModifiers::ALT),
            Some(Action::Confirm)
        );

        for (key, modifiers, expected) in [
            (KeyCode::F(3), none, None),
            (KeyCode::Char('x'), KeyModifiers::ALT, None),
            (KeyCode::Enter, none, Some(Action::FocusNext)),
        ] {
            let event = KeyEvent::new_with_kind(key, modifiers, KeyEventKind::Repeat);
            assert_eq!(settings.keybinds.action(event), expected);
        }

        for invalid in [
            r#"confirm "NoSuchKey";"#,
            r#"confirm "a";"#,
            r#"confirm "Shift+a";"#,
            r#"confirm "Shift+Tab";"#,
            r#"focus-prev "Shift+Tab" "BackTab";"#,
            r#"confirm "F3"; confirm "F4";"#,
            r#"other "F3";"#,
        ] {
            assert!(
                Settings::parse(&format!("keybinds {{ {invalid} }}")).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn password_mask_expands_ranges_and_deduplicates_candidates() {
        assert_eq!(Settings::default().password_mask, ['*']);
        let settings = Settings::parse(r#"password-mask "-a-cb●○◐-◓0-2-""#).unwrap();
        assert_eq!(
            settings.password_mask,
            ['-', 'a', 'b', 'c', '●', '○', '◐', '◑', '◒', '◓', '0', '1', '2']
        );
        assert!(Settings::parse(r#"password-mask """#)
            .unwrap()
            .password_mask
            .is_empty());
        for pattern in ["z-a", "a-b-c", "a--z", "a z", "\n", "é-́"] {
            let error = Settings::parse(&format!("password-mask {pattern:?}")).unwrap_err();
            assert!(error.to_string().contains("password-mask"), "{error}");
        }
    }

    #[test]
    fn invalid_config_is_reported_and_defaults_are_used() -> Result<()> {
        let directory =
            std::env::temp_dir().join(format!("drmgreet-config-{}", std::process::id()));
        fs::create_dir(&directory)?;
        let path = directory.join("config.kdl");
        assert_eq!(Settings::load_from(&path), Settings::default());
        assert!(crate::ui::log::take().is_empty());

        fs::write(&path, "font \"custom\"\nunknown-setting 1\n")?;
        let settings = Settings::load_from(&path);
        fs::remove_file(&path)?;
        fs::remove_dir(&directory)?;

        assert_eq!(settings, Settings::default());
        let log = crate::ui::log::take();
        assert!(log.contains(path.to_str().unwrap()));
        assert!(log.contains("unknown setting unknown-setting"));
        assert!(log.contains("using the built-in configuration"));
        Ok(())
    }

    #[test]
    fn embedded_template_keeps_optional_settings_disabled() -> Result<()> {
        assert!(DEFAULT_CONFIG.contains("// session-dirs "));
        let settings = Settings::parse(DEFAULT_CONFIG)?;
        assert_eq!(settings, Settings::default());
        assert!(settings.session_dirs.is_none());
        assert!(settings
            .panel
            .iter()
            .any(|panel| panel.position == "top left"));
        assert!(!settings
            .panel
            .iter()
            .flat_map(|panel| &panel.entry)
            .any(|entry| {
                matches!(entry, Entry::Text(text, ..) if *text == startup_time_template())
            }));
        Ok(())
    }

    #[test]
    fn obsolete_default_session_does_not_discard_other_settings() -> Result<()> {
        assert!(!DEFAULT_CONFIG.contains("default-session"));
        let settings = Settings::parse("default-session hyprland\nfont serif")?;
        assert_eq!(settings.font, "serif");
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
    image-fade-ms 400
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
                image_fade_ms: 400,
                ..AnimationSettings::default()
            }
        );
        Ok(())
    }

    #[test]
    fn text_accepts_named_commands_in_body_and_condition() -> Result<()> {
        let parse = |source: &str| {
            let document = source.parse::<KdlDocument>()?;
            parse_text(&document.nodes()[0])
        };
        assert_eq!(
            parse(r#"text "$HOME""#)?,
            (Template::parse("$HOME")?, false, None)
        );
        let (body, _, condition) = parse(r#"text "${cmd.hostname}" visible-if="${cmd.online}""#)?;
        assert_eq!(body.command_ids().collect::<Vec<_>>(), ["hostname"]);
        assert_eq!(
            condition.unwrap().command_ids().collect::<Vec<_>>(),
            ["online"]
        );
        assert_eq!(
            parse(r#"text "$${cmd.hostname}""#)?.0.command_ids().count(),
            0
        );
        assert_eq!(
            parse(r#"text "fixed" wrap=#true"#)?,
            (Template::parse("fixed")?, true, None)
        );
        assert!(parse(r#"text "${log}" wrap=#true"#)?.1);
        assert!(parse(r#"text "${cmd.hostname}" wrap=#true"#)?.1);
        assert!(parse(r#"text "Battery" visible-if="${battery.state}""#)?
            .2
            .is_some());
        for invalid in [
            r#"text template="removed""#,
            r#"text cmd="hostname" update=0"#,
            r#"text "fixed" visible-if="${cmd:0:hostname}""#,
            r#"text "${cmd:hostname}""#,
            r#"text "${cmd:5:hostname}""#,
            r#"text "fixed" visible-if="${unknown}""#,
            r#"text "fixed" wrap="true""#,
            r#"text "fixed" update=1"#,
            r#"text "${date:%F}" update=1"#,
            r#"text "${startup_time}" cmd="hostname""#,
            r#"text "${unknown}""#,
        ] {
            assert!(parse(invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn validates_named_commands_and_forward_references() -> Result<()> {
        let panel = r#"
panel {
    session
    user
    password
    text "${cmd.host}" visible-if="${cmd.online}"
}
"#;
        let host = r#"cmd host update=5 { script "hostname"; }"#;
        let online = r#"cmd online update=0 { script "printf 1"; }"#;
        let settings = Settings::parse(&format!("{panel}\n{host}\n{online}"))?;
        let default = settings.commands["shutdown"].confirm.as_ref().unwrap();
        assert_eq!(default.seconds, 1);
        assert_eq!(default.prompt, "Press again to continue...");
        let custom =
            Settings::parse(r#"cmd host { script "hostname"; confirm 5 prompt="Again"; }"#)?;
        let confirm = custom.commands["host"].confirm.as_ref().unwrap();
        assert_eq!(confirm.seconds, 5);
        assert_eq!(confirm.prompt, "Again");
        assert!(Settings::parse(r#"cmd host { script "hostname"; confirm 0; }"#).is_err());
        assert_eq!(settings.commands["host"].interval, Some(5));
        assert_eq!(settings.commands["online"].script, "printf 1");
        for invalid in [
            format!("{panel}\n{host}"),
            format!("{host}\n{host}"),
            r#"cmd host { script "hostname"; script "true"; }"#.into(),
            r#"cmd host update=-1 { script "hostname"; }"#.into(),
            r#"cmd "host.name" update=0 { script "hostname"; }"#.into(),
            r#"cmd host update=0 { script ""; }"#.into(),
        ] {
            assert!(Settings::parse(&invalid).is_err(), "{invalid}");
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
        assert_eq!(Settings::default().panel[1].align, Align::Left);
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

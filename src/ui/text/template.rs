use crate::Result;
use crate::{
    battery::{BatterySettings, Reading},
    input::keybinds::{Action, Keybinds},
};
use std::{borrow::Cow, cell::OnceCell, ffi::CString, mem::MaybeUninit, ptr};

#[cfg_attr(test, derive(Debug, PartialEq))]
enum Part {
    Text(String),
    Command(usize),
    StartupTime,
    Build,
    Preview,
    Log,
    Date(CString),
    Keybind(Action),
    KeybindObject,
    BatteryObject,
    BatteryPercentage,
    BatteryGlyph,
    BatteryState,
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) struct CommandSpec {
    pub(super) script: String,
    pub(super) interval: u32,
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct Template {
    parts: Vec<Part>,
    commands: Vec<CommandSpec>,
    has_date: bool,
    has_log: bool,
    needs_startup_time: bool,
    uses_battery: bool,
}

impl Template {
    pub(crate) fn parse(source: &str) -> Result<Self> {
        let mut parts = Vec::new();
        let mut commands = Vec::new();
        let mut rest = source;
        let mut has_date = false;
        let mut has_log = false;
        let mut needs_startup_time = false;
        let mut uses_battery = false;
        while let Some((literal, tail)) = rest.split_once("${") {
            if let Some(literal) = literal.strip_suffix('$') {
                if let Some((escaped, next)) = expression(tail) {
                    parts.push(Part::Text(format!("{literal}${{{escaped}}}")));
                    rest = next;
                } else {
                    parts.push(Part::Text(format!("{literal}${{{tail}")));
                    rest = "";
                }
                continue;
            }
            if !literal.is_empty() {
                parts.push(Part::Text(literal.into()));
            }
            let (variable, next) = expression(tail).ok_or("text template: missing closing }")?;
            if let Some(command) = variable.strip_prefix("cmd:") {
                let (interval, script) = command
                    .split_once(':')
                    .ok_or("text template: expected cmd:SECONDS:COMMAND")?;
                let interval = interval
                    .parse::<u32>()
                    .map_err(|_| "text template: command interval must be an unsigned integer")?;
                if script.trim().is_empty() || script.contains('\0') {
                    return Err(
                        "text template: expected a nonempty shell command without NUL bytes".into(),
                    );
                }
                parts.push(Part::Command(commands.len()));
                commands.push(CommandSpec {
                    script: script.replace(r"\}", "}"),
                    interval,
                });
            } else if variable == "startup_time" {
                needs_startup_time = true;
                parts.push(Part::StartupTime);
            } else if variable == "build" {
                parts.push(Part::Build);
            } else if variable == "preview" {
                parts.push(Part::Preview);
            } else if variable == "log" {
                has_log = true;
                parts.push(Part::Log);
            } else if variable == "battery" {
                uses_battery = true;
                parts.push(Part::BatteryObject);
            } else if variable == "battery.percentage" {
                uses_battery = true;
                parts.push(Part::BatteryPercentage);
            } else if variable == "battery.glyph" {
                uses_battery = true;
                parts.push(Part::BatteryGlyph);
            } else if variable == "battery.state" {
                uses_battery = true;
                parts.push(Part::BatteryState);
            } else if variable == "keybind" {
                parts.push(Part::KeybindObject);
            } else if let Some(name) = variable.strip_prefix("keybind.") {
                let action = Action::named(name)
                    .ok_or_else(|| format!("text template: unknown keybind action {name:?}"))?;
                parts.push(Part::Keybind(action));
            } else if let Some(format) = variable.strip_prefix("date:") {
                has_date = true;
                // A literal prefix distinguishes an empty result from a full strftime buffer.
                parts.push(Part::Date(CString::new(format!(" {format}"))?));
            } else {
                return Err(format!("text template: unknown variable {variable}").into());
            }
            rest = next;
        }
        if !rest.is_empty() {
            parts.push(Part::Text(rest.into()));
        }
        Ok(Self {
            parts,
            commands,
            has_date,
            has_log,
            needs_startup_time,
            uses_battery,
        })
    }

    pub(crate) fn has_commands(&self) -> bool {
        !self.commands.is_empty()
    }

    pub(super) fn commands(&self) -> &[CommandSpec] {
        &self.commands
    }

    pub(crate) fn uses_battery(&self) -> bool {
        self.uses_battery
    }

    pub(crate) fn revision(&self, frame: &TextFrame) -> TemplateRevision {
        (
            if self.has_date { frame.second } else { 0 },
            !self.needs_startup_time || frame.startup_time.is_some(),
            if self.has_log { frame.log_revision } else { 0 },
            if self.uses_battery {
                frame.battery
            } else {
                Reading::default()
            },
        )
    }

    pub(crate) fn render(&self, frame: &TextFrame) -> String {
        self.render_with_commands(frame, |_| "")
    }

    pub(super) fn render_with_commands<'a>(
        &self,
        frame: &TextFrame,
        command_output: impl Fn(usize) -> &'a str,
    ) -> String {
        let mut output = String::new();
        for part in &self.parts {
            if let Part::Command(index) = part {
                output.push_str(command_output(*index));
            } else if let Some(value) = part.value(frame) {
                value.append(&mut output, 0);
            }
        }
        output
    }
}

fn expression(tail: &str) -> Option<(&str, &str)> {
    if !tail.starts_with("cmd:") {
        return tail.split_once('}');
    }
    // Only command expressions allow a right brace escaped by a backslash.
    let end = tail.match_indices('}').find_map(|(index, _)| {
        let slashes = tail.as_bytes()[..index]
            .iter()
            .rev()
            .take_while(|&&byte| byte == b'\\')
            .count();
        (slashes % 2 == 0).then_some(index)
    })?;
    Some((&tail[..end], &tail[end + 1..]))
}

enum Value<'a> {
    Map(Vec<(&'static str, Value<'a>)>),
    String(Cow<'a, str>),
}

impl Value<'_> {
    fn append(&self, output: &mut String, depth: usize) {
        match self {
            Self::Map(entries) => {
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index != 0 {
                        output.push('\n');
                    }
                    for _ in 0..depth {
                        output.push_str("  ");
                    }
                    output.push_str(key);
                    match value {
                        Self::Map(_) => output.push_str(" :\n"),
                        Self::String(_) => output.push_str(" : "),
                    }
                    value.append(output, depth + 1);
                }
            }
            Self::String(text) => output.push_str(text),
        }
    }
}

impl Part {
    fn value<'a>(&'a self, frame: &'a TextFrame<'_>) -> Option<Value<'a>> {
        let text = match self {
            Self::Text(text) => text.as_str(),
            Self::Command(_) => return None,
            Self::StartupTime => frame.startup_time?,
            Self::Build => env!("DRMGREET_BUILD_TIME"),
            Self::Preview if frame.preview => "preview mode",
            Self::Preview => "",
            Self::Log => frame.log,
            Self::Keybind(action) => return keybind_value(frame.keybinds?, *action),
            Self::KeybindObject => {
                let bindings = frame.keybinds?;
                return Some(Value::Map(
                    Action::NAMED
                        .into_iter()
                        .filter_map(|(name, action)| Some((name, keybind_value(bindings, action)?)))
                        .collect(),
                ));
            }
            Self::BatteryObject => {
                return Some(Value::Map(
                    [
                        ("state", Self::BatteryState.value(frame)),
                        ("percentage", Self::BatteryPercentage.value(frame)),
                        ("glyph", Self::BatteryGlyph.value(frame)),
                    ]
                    .into_iter()
                    .filter_map(|(name, value)| Some((name, value?)))
                    .collect(),
                ));
            }
            Self::BatteryPercentage => {
                return Some(Value::String(Cow::Owned(
                    frame.battery.percentage?.to_string(),
                )));
            }
            Self::BatteryGlyph => frame.battery_settings?.glyph(frame.battery.percentage?)?,
            Self::BatteryState => {
                let value = &frame.battery_settings?.state[frame.battery.state? as usize];
                if value.is_empty() {
                    return None;
                }
                value
            }
            Self::Date(format) => {
                let mut text = String::new();
                append_date(&mut text, frame.local_time()?, format);
                return Some(Value::String(Cow::Owned(text)));
            }
        };
        Some(Value::String(Cow::Borrowed(text)))
    }
}

fn keybind_value(bindings: &Keybinds, action: Action) -> Option<Value<'_>> {
    let mut labels = bindings.labels(action);
    let first = labels.next()?;
    let Some(second) = labels.next() else {
        return Some(Value::String(Cow::Borrowed(first)));
    };
    let mut text = [first, second].join(" / ");
    for label in labels {
        text.push_str(" / ");
        text.push_str(label);
    }
    Some(Value::String(Cow::Owned(text)))
}

pub(crate) type TemplateRevision = (libc::time_t, bool, u64, Reading);

pub(crate) struct TextFrame<'a> {
    second: libc::time_t,
    pub(crate) startup_time: Option<&'a str>,
    pub(crate) preview: bool,
    pub(crate) log: &'a str,
    pub(crate) keybinds: Option<&'a Keybinds>,
    pub(crate) log_revision: u64,
    pub(crate) battery: Reading,
    pub(crate) battery_settings: Option<&'a BatterySettings>,
    local: OnceCell<Option<libc::tm>>,
}

impl<'a> TextFrame<'a> {
    pub(crate) fn new(startup_time: Option<&'a str>) -> Self {
        // SAFETY: A null pointer requests the time without storing it through a pointer.
        Self::at(unsafe { libc::time(ptr::null_mut()) }, startup_time)
    }

    pub(crate) fn at(second: libc::time_t, startup_time: Option<&'a str>) -> Self {
        Self {
            second,
            startup_time,
            preview: false,
            log: "",
            keybinds: None,
            log_revision: 0,
            battery: Reading::default(),
            battery_settings: None,
            local: OnceCell::new(),
        }
    }

    fn local_time(&self) -> Option<&libc::tm> {
        self.local
            .get_or_init(|| {
                let mut local = MaybeUninit::uninit();
                // SAFETY: localtime_r initializes local when it returns a non-null pointer.
                unsafe {
                    let result = libc::localtime_r(&self.second, local.as_mut_ptr());
                    (!result.is_null()).then(|| local.assume_init())
                }
            })
            .as_ref()
    }
}

struct DateLocale(libc::locale_t);

impl Drop for DateLocale {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { libc::freelocale(self.0) };
        }
    }
}

thread_local! {
    // Use the process environment for date formatting without changing the global locale.
    static DATE_LOCALE: DateLocale = DateLocale(unsafe {
        libc::newlocale(libc::LC_TIME_MASK, c"".as_ptr(), ptr::null_mut())
    });
}

fn append_date(output: &mut String, date: &libc::tm, format: &CString) {
    let mut bytes = [0u8; 4096];
    let written = DATE_LOCALE.with(|locale| {
        // SAFETY: The output buffer is writable and date and format are initialized.
        unsafe {
            if locale.0.is_null() {
                libc::strftime(
                    bytes.as_mut_ptr().cast(),
                    bytes.len(),
                    format.as_ptr(),
                    date,
                )
            } else {
                libc::strftime_l(
                    bytes.as_mut_ptr().cast(),
                    bytes.len(),
                    format.as_ptr(),
                    date,
                    locale.0,
                )
            }
        }
    });
    if written > 0 {
        output.push_str(&String::from_utf8_lossy(&bytes[1..written]));
    }
}

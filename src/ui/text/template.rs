use super::commands::Commands;
use crate::Result;
use crate::{
    battery::{BatterySettings, Reading},
    input::keybinds::{Action, Keybinds},
};
use std::{borrow::Cow, cell::OnceCell, ffi::CString, mem::MaybeUninit, ptr};

#[cfg_attr(test, derive(Debug, PartialEq))]
enum Part {
    Text(String),
    Command(String),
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
pub(crate) struct Template {
    parts: Vec<Part>,
    uses_commands: bool,
    has_date: bool,
    has_log: bool,
    needs_startup_time: bool,
    uses_battery: bool,
}

impl Template {
    pub(crate) fn parse(source: &str) -> Result<Self> {
        let mut parts = Vec::new();
        let mut uses_commands = false;
        let mut rest = source;
        let mut has_date = false;
        let mut has_log = false;
        let mut needs_startup_time = false;
        let mut uses_battery = false;
        while let Some((literal, tail)) = rest.split_once("${") {
            if let Some(literal) = literal.strip_suffix('$') {
                if let Some((escaped, next)) = tail.split_once('}') {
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
            let (variable, next) = tail
                .split_once('}')
                .ok_or("text template: missing closing }")?;
            if let Some(id) = variable.strip_prefix("cmd.") {
                uses_commands = true;
                parts.push(Part::Command(id.into()));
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
            uses_commands,
            has_date,
            has_log,
            needs_startup_time,
            uses_battery,
        })
    }

    pub(crate) fn command_ids(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|part| match part {
            Part::Command(id) => Some(id.as_str()),
            _ => None,
        })
    }

    pub(crate) fn uses_battery(&self) -> bool {
        self.uses_battery
    }

    pub(crate) fn revision(&self, frame: &TextFrame) -> TemplateRevision {
        (
            if self.has_date { frame.second } else { 0 },
            !self.needs_startup_time || frame.startup_time.is_some(),
            if self.has_log { frame.log_revision } else { 0 },
            if self.uses_commands {
                frame.commands.map_or(0, Commands::revision)
            } else {
                0
            },
            if self.uses_battery {
                frame.battery
            } else {
                Reading::default()
            },
        )
    }

    pub(crate) fn render(&self, frame: &TextFrame) -> String {
        let mut output = String::new();
        for part in &self.parts {
            if let Some(value) = part.value(frame) {
                value.append(&mut output, 0);
            }
        }
        output
    }
}

enum Value<'a> {
    Map(Vec<(Cow<'a, str>, Value<'a>)>),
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
            Self::Command(id) => frame.commands?.output(id)?,
            Self::StartupTime => frame.startup_time?,
            Self::Build => env!("DRMGREET_BUILD_TIME"),
            Self::Preview if frame.preview => "preview mode",
            Self::Preview => "",
            Self::Log => frame.log,
            Self::Keybind(action) => return keybind_value(frame.keybinds?, action),
            Self::KeybindObject => {
                let bindings = frame.keybinds?;
                return Some(Value::Map(
                    Action::NAMED
                        .into_iter()
                        .filter_map(|(name, action)| {
                            Some((Cow::Borrowed(name), keybind_value(bindings, &action)?))
                        })
                        .chain(
                            bindings
                                .command_ids()
                                .collect::<std::collections::BTreeSet<_>>()
                                .into_iter()
                                .filter_map(|id| {
                                    Some((
                                        Cow::Owned(format!("cmd.{id}")),
                                        keybind_value(bindings, &Action::Command(id.into()))?,
                                    ))
                                }),
                        )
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
                    .filter_map(|(name, value)| Some((Cow::Borrowed(name), value?)))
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

fn keybind_value<'a>(bindings: &'a Keybinds, action: &Action) -> Option<Value<'a>> {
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

pub(crate) type TemplateRevision = (libc::time_t, bool, u64, u64, Reading);

pub(crate) struct TextFrame<'a> {
    second: libc::time_t,
    pub(crate) startup_time: Option<&'a str>,
    pub(crate) preview: bool,
    pub(crate) log: &'a str,
    pub(crate) keybinds: Option<&'a Keybinds>,
    pub(crate) log_revision: u64,
    pub(crate) commands: Option<&'a Commands<'a>>,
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
            commands: None,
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

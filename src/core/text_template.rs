use super::{
    battery::Reading,
    keybinds::{Action, Keybinds},
};
use crate::Result;
use std::{borrow::Cow, cell::OnceCell, ffi::CString, fmt::Write, mem::MaybeUninit, ptr};

#[cfg_attr(test, derive(Debug, PartialEq))]
enum Part {
    Text(String),
    StartupTime,
    Build,
    Log,
    Date(CString),
    Keybind(Action),
    KeybindObject,
    BatteryObject,
    BatteryCapacity,
    BatteryCharging(Option<[String; 2]>),
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct Template {
    parts: Vec<Part>,
    has_date: bool,
    has_log: bool,
    needs_startup_time: bool,
    uses_battery: bool,
}

impl Template {
    pub(crate) fn parse(source: &str) -> Result<Self> {
        let mut parts = Vec::new();
        let mut rest = source;
        let mut has_date = false;
        let mut has_log = false;
        let mut needs_startup_time = false;
        let mut uses_battery = false;
        while let Some((literal, tail)) = rest.split_once("${") {
            if !literal.is_empty() {
                parts.push(Part::Text(literal.into()));
            }
            if let Some(branches) = tail
                .strip_prefix("battery.charging")
                .map(str::trim_start)
                .and_then(|suffix| suffix.strip_prefix('?'))
            {
                let (when_true, next) = branch_string(branches)?;
                let next = next
                    .trim_start()
                    .strip_prefix(':')
                    .ok_or("text template: expected : after the true branch")?;
                let (when_false, next) = branch_string(next)?;
                rest = next
                    .trim_start()
                    .strip_prefix('}')
                    .ok_or("text template: expected } after the false branch")?;
                uses_battery = true;
                parts.push(Part::BatteryCharging(Some([when_false, when_true])));
                continue;
            }
            let (variable, next) = tail
                .split_once('}')
                .ok_or("text template: missing closing }")?;
            if variable == "startup_time" {
                needs_startup_time = true;
                parts.push(Part::StartupTime);
            } else if variable == "build" {
                parts.push(Part::Build);
            } else if variable == "log" {
                has_log = true;
                parts.push(Part::Log);
            } else if variable == "battery" {
                uses_battery = true;
                parts.push(Part::BatteryObject);
            } else if variable == "battery.capacity" {
                uses_battery = true;
                parts.push(Part::BatteryCapacity);
            } else if variable == "battery.charging" {
                uses_battery = true;
                parts.push(Part::BatteryCharging(None));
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
            has_date,
            has_log,
            needs_startup_time,
            uses_battery,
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
                value.append(&mut output);
            }
        }
        output
    }
}

enum Value<'a> {
    Map(Vec<(&'static str, Value<'a>)>),
    String(Cow<'a, str>),
    Normalized(f64),
}

impl Value<'_> {
    fn append(&self, output: &mut String) {
        match self {
            Self::Map(entries) => {
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index != 0 {
                        output.push('\n');
                    }
                    output.push_str(key);
                    output.push_str(" : ");
                    value.append(output);
                }
            }
            Self::String(text) => output.push_str(text),
            Self::Normalized(value) => {
                write!(output, "{:.0}%", value * 100.0).expect("writing to a String cannot fail");
            }
        }
    }
}

impl Part {
    fn value<'a>(&'a self, frame: &'a TextFrame<'_>) -> Option<Value<'a>> {
        let text = match self {
            Self::Text(text) => text.as_str(),
            Self::StartupTime => frame.startup_time?,
            Self::Build => env!("DRMGREET_BUILD_TIME"),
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
                        ("capacity", battery_capacity(frame.battery)),
                        ("charging", battery_charging(frame.battery)),
                    ]
                    .into_iter()
                    .filter_map(|(name, value)| Some((name, value?)))
                    .collect(),
                ));
            }
            Self::BatteryCapacity => {
                return battery_capacity(frame.battery);
            }
            Self::BatteryCharging(Some(branches)) => {
                &branches[usize::from(frame.battery.charging?)]
            }
            Self::BatteryCharging(None) => return battery_charging(frame.battery),
            Self::Date(format) => {
                let mut text = String::new();
                append_date(&mut text, frame.local_time()?, format);
                return Some(Value::String(Cow::Owned(text)));
            }
        };
        Some(Value::String(Cow::Borrowed(text)))
    }
}

fn battery_capacity(reading: Reading) -> Option<Value<'static>> {
    Some(Value::Normalized(f64::from(reading.capacity?) / 100.0))
}

fn battery_charging(reading: Reading) -> Option<Value<'static>> {
    Some(Value::Normalized(f64::from(u8::from(reading.charging?))))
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

fn branch_string(source: &str) -> Result<(String, &str)> {
    let source = source
        .trim_start()
        .strip_prefix('"')
        .ok_or("text template: expected a quoted branch string")?;
    let mut chars = source.chars();
    let mut text = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Ok((text, chars.as_str())),
            '\\' => text.push(match chars.next() {
                Some(ch @ ('"' | '\\')) => ch,
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                _ => return Err("text template: invalid branch string escape".into()),
            }),
            ch => text.push(ch),
        }
    }
    Err("text template: unterminated branch string".into())
}

pub(crate) type TemplateRevision = (libc::time_t, bool, u64, Reading);

pub(crate) struct TextFrame<'a> {
    second: libc::time_t,
    pub(crate) startup_time: Option<&'a str>,
    pub(crate) log: &'a str,
    pub(crate) keybinds: Option<&'a Keybinds>,
    pub(crate) log_revision: u64,
    pub(crate) battery: Reading,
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
            log: "",
            keybinds: None,
            log_revision: 0,
            battery: Reading::default(),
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

use crate::{
    keybinds::{Action, Keybinds},
    Result,
};
use std::{cell::OnceCell, ffi::CString, mem::MaybeUninit, ptr};

#[cfg_attr(test, derive(Debug, PartialEq))]
enum Part {
    Text(String),
    StartupTime,
    Log,
    Date(CString),
    Keybind(Action),
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct Template {
    parts: Vec<Part>,
    has_date: bool,
    has_log: bool,
    needs_startup_time: bool,
}

impl Template {
    pub(crate) fn parse(source: &str) -> Result<Self> {
        let mut parts = Vec::new();
        let mut rest = source;
        let mut has_date = false;
        let mut has_log = false;
        let mut needs_startup_time = false;
        while let Some((literal, tail)) = rest.split_once("${") {
            if !literal.is_empty() {
                parts.push(Part::Text(literal.into()));
            }
            let (variable, next) = tail
                .split_once('}')
                .ok_or("text template: missing closing }")?;
            if variable == "startup_time" {
                needs_startup_time = true;
                parts.push(Part::StartupTime);
            } else if variable == "log" {
                has_log = true;
                parts.push(Part::Log);
            } else if let Some(name) = variable.strip_prefix("keybind:") {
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
        })
    }

    pub(crate) fn revision(&self, frame: &TextFrame) -> (libc::time_t, bool, u64) {
        (
            if self.has_date { frame.second } else { 0 },
            !self.needs_startup_time || frame.startup_time.is_some(),
            if self.has_log { frame.log_revision } else { 0 },
        )
    }

    pub(crate) fn render(&self, frame: &TextFrame) -> String {
        let mut output = String::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => output.push_str(text),
                Part::StartupTime => output.push_str(frame.startup_time.unwrap_or_default()),
                Part::Log => output.push_str(frame.log),
                Part::Keybind(action) => {
                    if let Some(bindings) = frame.keybinds {
                        let mut labels = bindings.labels(*action);
                        if let Some(first) = labels.next() {
                            output.push_str(first);
                            for label in labels {
                                output.push_str(" / ");
                                output.push_str(label);
                            }
                        }
                    }
                }
                Part::Date(format) => {
                    if let Some(date) = frame.local_time() {
                        append_date(&mut output, date, format);
                    }
                }
            }
        }
        output
    }
}

pub(crate) struct TextFrame<'a> {
    second: libc::time_t,
    pub(crate) startup_time: Option<&'a str>,
    pub(crate) log: &'a str,
    pub(crate) keybinds: Option<&'a Keybinds>,
    pub(crate) log_revision: u64,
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

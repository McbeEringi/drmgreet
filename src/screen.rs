use crate::{
    config::Settings,
    display::Display,
    form::{Field, Form, Prompt},
    sessions::Session,
    text::Canvas,
    Result,
};
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind},
    terminal,
};
use rustix::event::{poll, PollFd, PollFlags};
use std::{
    io,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

fn safe(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

pub(crate) struct Screen<'a> {
    settings: &'a Settings,
    display: Display,
    stopping: Arc<AtomicBool>,
    clock: String,
    clock_updated: Option<Instant>,
}

impl Drop for Screen<'_> {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

fn line(
    out: &mut Canvas,
    text: &str,
    row: i32,
    height: u16,
    width: u16,
    focused: bool,
    brightness: u8,
) {
    if !(0..i32::from(height)).contains(&row) || width < 2 {
        return;
    }
    let markers = focused && width >= 5;
    let padding = if markers { 4 } else { 0 };
    let limit = width - padding;
    let text = safe(text);
    let mut cells = 0;
    let visible: String = text
        .chars()
        .take_while(|ch| {
            cells += UnicodeWidthChar::width(*ch).unwrap_or(0) as u16;
            cells <= limit
        })
        .collect();
    let cells = UnicodeWidthStr::width(visible.as_str()) as u16;
    let start = (width - cells - padding) / 2;
    let row = row as u16;
    if markers {
        out.text(start, row, ">", 255);
        out.text(start + cells + 3, row, "<", 255);
    }
    out.text(start + padding / 2, row, &visible, brightness);
}

fn paint(out: &mut Canvas, settings: &Settings, clock: &str, form: &Form, sessions: &[Session]) {
    let (width, height) = out.dimensions();
    let middle = i32::from(height) / 2;
    line(
        out,
        &settings.greeting,
        middle - 4,
        height,
        width,
        false,
        255,
    );
    line(out, clock, middle - 3, height, width, false, 255);
    let (auth_label, auth_value) = match &form.prompt {
        Some(Prompt::Text { label, secret }) => {
            let label = if label.is_empty() {
                if *secret {
                    "Password"
                } else {
                    "Response"
                }
            } else {
                label
            };
            let value = if *secret {
                "*".repeat(form.answer.chars().count())
            } else {
                form.answer.clone()
            };
            (label, value)
        }
        Some(Prompt::Notice) => ("Response", "Press Enter to continue".into()),
        None if form.retry => ("Password", "Press Enter to retry".into()),
        None => ("Password", "*".repeat(form.answer.chars().count())),
    };
    let rows = [
        (
            Field::Session,
            "Session",
            form.session.map_or("", |index| &sessions[index].name),
        ),
        (
            Field::User,
            "User",
            form.user_edit.as_deref().unwrap_or(&form.user),
        ),
        (Field::Password, auth_label, &auth_value),
    ];
    for (index, (field, label, value)) in rows.into_iter().enumerate() {
        let row = middle - 1 + index as i32;
        let (text, brightness) = if value.is_empty() {
            (label, 128)
        } else {
            (value, 255)
        };
        line(
            out,
            text,
            row,
            height,
            width,
            form.focus == field,
            brightness,
        );
    }

    for (index, text) in form.notice.lines().enumerate() {
        line(
            out,
            text,
            middle + 3 + index as i32,
            height.saturating_sub(2),
            width,
            false,
            255,
        );
    }
    if height >= 8 && settings.state.is_none() {
        line(
            out,
            "Preview: demo password is demo",
            i32::from(height) - 2,
            height,
            width,
            false,
            255,
        );
    }
    if height >= 6 {
        line(
            out,
            "Tab / Up / Down: focus   Left / Right: choose   Enter: next",
            i32::from(height) - 1,
            height,
            width,
            false,
            255,
        );
    }
}

impl<'a> Screen<'a> {
    pub(crate) fn open(settings: &'a Settings) -> Result<Self> {
        let stopping = Arc::new(AtomicBool::new(false));
        for signal in [
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGINT,
            signal_hook::consts::SIGHUP,
        ] {
            signal_hook::flag::register(signal, stopping.clone())?;
        }
        let display = Display::open()?;
        terminal::enable_raw_mode()?;
        Ok(Self {
            settings,
            display,
            stopping,
            clock: String::new(),
            clock_updated: None,
        })
    }

    fn draw(&mut self, form: &Form, sessions: &[Session]) -> Result<()> {
        let settings = self.settings;
        let clock = &self.clock;
        self.display
            .draw(|out| paint(out, settings, clock, form, sessions))?;
        Ok(())
    }

    pub(crate) fn key(&mut self, form: &Form, sessions: &[Session]) -> Result<KeyEvent> {
        let mut redraw = true;
        loop {
            if self.stopping.load(Ordering::Relaxed) {
                return Err("interrupted".into());
            }
            // A PTY can hang up without sending SIGHUP to this process.
            let stdin = io::stdin();
            let mut input = [PollFd::new(&stdin, PollFlags::IN)];
            match poll(&mut input, 0) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
            if input[0]
                .revents()
                .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
            {
                return Err("terminal disconnected".into());
            }
            if self
                .clock_updated
                .is_none_or(|time| time.elapsed() >= Duration::from_secs(1))
            {
                let next = Command::new("date")
                    .arg(format!("+{}", self.settings.time_format))
                    .output()
                    .ok()
                    .filter(|out| out.status.success())
                    .map(|out| safe(&String::from_utf8_lossy(&out.stdout)))
                    .unwrap_or_default();
                redraw |= next != self.clock;
                self.clock = next;
                self.clock_updated = Some(Instant::now());
            }
            if !self.display.update_vt()? {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            if redraw || self.display.needs_modeset() {
                self.draw(form, sessions)?;
                redraw = false;
            }
            if event::poll(Duration::from_millis(50))? {
                match event::read()? {
                    Event::Key(key)
                        if key.kind == KeyEventKind::Press
                            || (key.kind == KeyEventKind::Repeat && key.code != KeyCode::Enter) =>
                    {
                        return Ok(key)
                    }
                    Event::Resize(..) => redraw = true,
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Fonts;

    #[test]
    #[ignore = "requires a system Fontconfig installation and a font"]
    fn paint_masks_secrets_on_a_drm_sized_buffer() -> Result<()> {
        let settings = Settings::load(true)?;
        let mut fonts = Fonts::load()?;
        let width = 800;
        let height = 600;
        let pitch = 3328;
        let mut pixels = vec![0; pitch * usize::from(height)];
        let mut form = Form {
            focus: Field::Password,
            session: Some(0),
            session_picked: false,
            user: String::new(),
            user_edit: None,
            answer: "test".into(),
            prompt: None,
            notice: String::new(),
            retry: false,
        };
        let sessions = crate::sessions::load(true);
        let mut render = |form: &Form| {
            pixels.fill(0);
            paint(
                &mut Canvas {
                    pixels: &mut pixels,
                    pitch,
                    width,
                    height,
                    fonts: &mut fonts,
                },
                &settings,
                "2026-12-29 00:00",
                form,
                &sessions,
            );
            pixels.clone()
        };
        let first = render(&form);
        assert!(first.iter().any(|&byte| byte != 0));
        form.answer = "pass".into();
        assert_eq!(first, render(&form));
        form.user = "demo".into();
        form.prompt = Some(Prompt::Text {
            label: "Password".into(),
            secret: true,
        });
        let after_selection = render(&form);
        form.answer = "test".into();
        assert_eq!(after_selection, render(&form));
        form.answer.clear();
        assert_ne!(after_selection, render(&form));
        Ok(())
    }
}

use crate::{
    config::Settings,
    display::Display,
    form::{Field, Form, Prompt},
    sessions::Session,
    text::{Canvas, UiElement, CELL_WIDTH},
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

fn safe(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

pub(crate) struct Screen<'a> {
    settings: &'a Settings,
    preview: bool,
    display: Display,
    stopping: Arc<AtomicBool>,
    clock: String,
    clock_updated: Option<Instant>,
    started: Instant,
    startup: Option<String>,
}

impl Drop for Screen<'_> {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

const FOCUS_WIDTH: i32 = 440;
const FOCUS_GAP: i32 = CELL_WIDTH as i32;

fn line(
    out: &mut Canvas,
    text: &str,
    row: i32,
    height: u16,
    focused: bool,
    element: UiElement,
    brightness: u8,
) {
    if !(0..i32::from(height)).contains(&row) {
        return;
    }
    let width = i32::from(out.width);
    let baseline = out.baseline(row);
    let text = safe(text);
    let markers = if focused {
        let (_, left) = out.measure(">", width);
        let (_, right) = out.measure("<", width);
        let side = (left.end - left.start).max(right.end - right.start) + FOCUS_GAP;
        (!left.is_empty() && !right.is_empty() && width > 2 * side).then_some((left, right, side))
    } else {
        None
    };
    let padding = markers.as_ref().map_or(0, |(_, _, side)| 2 * side);
    let (visible, bounds) = out.measure(&text, width - padding);
    let text_width = bounds.end - bounds.start;
    out.text(
        (width - text_width) / 2 - bounds.start,
        baseline,
        visible,
        element,
        brightness,
    );
    if let Some((left, right, _)) = markers {
        let span = FOCUS_WIDTH.max(text_width + padding).min(width);
        let start = (width - span) / 2;
        out.text(
            start - left.start,
            baseline,
            ">",
            UiElement::FocusMarker,
            255,
        );
        out.text(
            start + span - right.end,
            baseline,
            "<",
            UiElement::FocusMarker,
            255,
        );
    }
}

fn paint(
    out: &mut Canvas,
    settings: &Settings,
    preview: bool,
    clock: &str,
    form: &Form,
    sessions: &[Session],
) {
    let height = out.rows();
    let middle = i32::from(height) / 2;
    line(
        out,
        &settings.greeting,
        middle - 4,
        height,
        false,
        UiElement::Greeting,
        255,
    );
    line(out, clock, middle - 3, height, false, UiElement::Clock, 255);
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
        let element = match field {
            Field::Session => UiElement::Session,
            Field::User => UiElement::User,
            Field::Password => UiElement::Password,
        };
        line(
            out,
            text,
            row,
            height,
            form.focus == field,
            element,
            brightness,
        );
    }

    let preview_banner = height >= 10 && preview;
    let notice_end = height.saturating_sub(if preview_banner { 3 } else { 2 });
    for (index, text) in form.notice.lines().enumerate() {
        line(
            out,
            text,
            middle + 3 + index as i32,
            notice_end,
            false,
            UiElement::Notice,
            255,
        );
    }
    if preview_banner {
        line(
            out,
            "Preview mode",
            i32::from(height) - 3,
            height,
            false,
            UiElement::Preview,
            255,
        );
    }
    if height >= 7 {
        line(
            out,
            "Tab / Up / Down: focus   Left / Right: choose   Enter: next",
            i32::from(height) - 2,
            height,
            false,
            UiElement::Help,
            255,
        );
    }
}

fn startup_footer(out: &mut Canvas, text: &str) {
    if out.rows() < 5 {
        return;
    }
    let margin = 8;
    let (visible, bounds) = out.measure(text, i32::from(out.width) - 2 * margin);
    out.text(
        margin - bounds.start,
        out.baseline(i32::from(out.rows()) - 1),
        visible,
        UiElement::Startup,
        255,
    );
}

impl<'a> Screen<'a> {
    pub(crate) fn open(settings: &'a Settings, preview: bool, started: Instant) -> Result<Self> {
        let stopping = Arc::new(AtomicBool::new(false));
        for signal in [
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGINT,
            signal_hook::consts::SIGHUP,
        ] {
            signal_hook::flag::register(signal, stopping.clone())?;
        }
        let display = Display::open(settings)?;
        terminal::enable_raw_mode()?;
        Ok(Self {
            settings,
            preview,
            display,
            stopping,
            clock: String::new(),
            clock_updated: None,
            started,
            startup: None,
        })
    }

    fn draw(&mut self, form: &Form, sessions: &[Session]) -> Result<()> {
        let settings = self.settings;
        let preview = self.preview;
        let clock = &self.clock;
        let present = |display: &mut Display, startup: Option<&str>| {
            display.draw(|out| {
                paint(out, settings, preview, clock, form, sessions);
                if let Some(text) = startup {
                    startup_footer(out, text);
                }
            })
        };
        present(&mut self.display, self.startup.as_deref())?;
        if settings.show_startup_time && self.startup.is_none() {
            // The first DRM commit has returned. Show the time in the next frame.
            self.startup = Some(format!(
                "Startup: {} ms",
                self.started.elapsed().as_millis()
            ));
            present(&mut self.display, self.startup.as_deref())?;
        }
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
            if !self.display.update()? {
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
    use crate::text::{Fonts, Target};

    #[test]
    #[ignore = "requires a system Fontconfig installation and a font"]
    fn centers_glyph_ink_and_expands_focus_markers_only_for_long_text() -> Result<()> {
        let width = 801u16;
        let height = 48u16;
        let pitch = usize::from(width) * 4;
        let mut pixels = vec![0; pitch * usize::from(height)];
        let mut fonts = Fonts::load("monospace")?;
        let mut render = |text: &str, focused| {
            pixels.fill(0);
            line(
                &mut Canvas {
                    target: Target::Pixels {
                        pixels: &mut pixels,
                        pitch,
                    },
                    width,
                    height,
                    fonts: &mut fonts,
                },
                text,
                0,
                2,
                focused,
                UiElement::User,
                255,
            );
            let mut columns = (0..width).filter(|&x| {
                pixels
                    .chunks_exact(pitch)
                    .any(|row| row[usize::from(x) * 4] != 0)
            });
            let left = columns.next().expect("text is visible");
            let right = columns.next_back().unwrap_or(left) + 1;
            assert!((i32::from(left) + i32::from(right) - i32::from(width)).abs() <= 1);
            left..right
        };
        render("Odd", false);
        render("Even", false);
        let short = render("Odd", true);
        assert_eq!(short, render("Even", true));
        assert_eq!(i32::from(short.end - short.start), FOCUS_WIDTH);
        let long = render(&"W".repeat(50), true);
        assert!(long.start < short.start && long.end > short.end);
        Ok(())
    }

    #[test]
    #[ignore = "requires a system Fontconfig installation and a font"]
    fn paint_masks_secrets_on_a_drm_sized_buffer() -> Result<()> {
        let settings = Settings::default();
        let mut fonts = Fonts::load("monospace")?;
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
        let sessions = crate::sessions::load(true, None);
        let mut render = |form: &Form| {
            pixels.fill(0);
            paint(
                &mut Canvas {
                    target: Target::Pixels {
                        pixels: &mut pixels,
                        pitch,
                    },
                    width,
                    height,
                    fonts: &mut fonts,
                },
                &settings,
                true,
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

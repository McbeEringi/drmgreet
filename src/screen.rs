use crate::{
    config::Settings,
    display::Display,
    form::{Field, Form, Prompt},
    layout::field_rect,
    sessions::Session,
    text::{Canvas, UiElement},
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
    focus: Option<FocusAnimation>,
}

impl Drop for Screen<'_> {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

const FOCUS_DURATION: Duration = Duration::from_millis(140);
const ANIMATION_FRAME: Duration = Duration::from_millis(16);
const INPUT_TIMEOUT: Duration = Duration::from_millis(50);

struct FocusAnimation {
    from: f32,
    target: Field,
    started: Option<Instant>,
}

impl FocusAnimation {
    fn new(target: Field) -> Self {
        Self {
            from: target.row() as f32,
            target,
            started: None,
        }
    }

    fn position(&self, now: Instant) -> f32 {
        let target = self.target.row() as f32;
        self.started.map_or(target, |started| {
            let progress =
                (now.duration_since(started).as_secs_f32() / FOCUS_DURATION.as_secs_f32()).min(1.0);
            let eased = progress * progress * (3.0 - 2.0 * progress);
            self.from + (target - self.from) * eased
        })
    }

    fn update(&mut self, target: Field, now: Instant) -> (f32, bool) {
        if self.target != target {
            self.from = self.position(now);
            self.target = target;
            self.started = Some(now);
        }
        let position = self.position(now);
        let changed = self.started.is_some();
        if self
            .started
            .is_some_and(|started| now.duration_since(started) >= FOCUS_DURATION)
        {
            self.started = None;
        }
        (position, changed)
    }
}

fn line(out: &mut Canvas, text: &str, row: i32, height: u16, element: UiElement, brightness: u8) {
    if !(0..i32::from(height)).contains(&row) {
        return;
    }
    let width = i32::from(out.width);
    let text = safe(text);
    let (visible, bounds) = out.measure(&text, width);
    let text_width = bounds.end - bounds.start;
    out.text(
        (width - text_width) / 2 - bounds.start,
        out.baseline(row),
        visible,
        element,
        brightness,
    );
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
        UiElement::Greeting,
        255,
    );
    line(out, clock, middle - 3, height, UiElement::Clock, 255);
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
    for (field, label, value) in rows {
        let row = middle - 1 + field.row() as i32;
        if !(0..i32::from(height)).contains(&row) {
            continue;
        }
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
        out.field_text(
            out.baseline(row),
            &safe(text),
            element,
            brightness,
            field_rect(
                out.width,
                out.height,
                field.row() as f32,
                settings.field_width.get(),
            ),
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
            focus: None,
        })
    }

    fn draw(
        &mut self,
        form: &Form,
        sessions: &[Session],
        focus: f32,
        redraw_ui: bool,
    ) -> Result<()> {
        let settings = self.settings;
        let preview = self.preview;
        let clock = &self.clock;
        let present = |display: &mut Display, startup: Option<&str>, redraw_ui| {
            display.draw(focus, settings.field_width.get(), redraw_ui, |out| {
                paint(out, settings, preview, clock, form, sessions);
                if let Some(text) = startup {
                    startup_footer(out, text);
                }
            })
        };
        present(&mut self.display, self.startup.as_deref(), redraw_ui)?;
        if settings.show_startup_time && self.startup.is_none() {
            // The first DRM commit has returned. Show the time in the next frame.
            self.startup = Some(format!(
                "Startup: {} ms",
                self.started.elapsed().as_millis()
            ));
            present(&mut self.display, self.startup.as_deref(), true)?;
        }
        Ok(())
    }

    pub(crate) fn key(
        &mut self,
        form: &Form,
        sessions: &[Session],
        mut redraw: bool,
    ) -> Result<KeyEvent> {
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
            let frame_start = Instant::now();
            let animation = self
                .focus
                .get_or_insert_with(|| FocusAnimation::new(form.focus));
            let (focus, moving) = animation.update(form.focus, frame_start);
            let animating = animation.started.is_some();
            let redraw_ui = redraw || self.display.needs_modeset();
            if redraw_ui || moving {
                self.draw(form, sessions, focus, redraw_ui)?;
                redraw = false;
            }
            let timeout = if animating {
                ANIMATION_FRAME
                    .saturating_sub(frame_start.elapsed())
                    .max(Duration::from_millis(1))
            } else {
                INPUT_TIMEOUT
            };
            if event::poll(timeout)? {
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
    fn retargets_focus_from_its_current_position() {
        let now = Instant::now();
        let halfway = now + FOCUS_DURATION / 2;
        let mut focus = FocusAnimation::new(Field::User);
        assert_eq!(focus.update(Field::User, now), (1.0, false));
        assert_eq!(focus.update(Field::Password, now), (1.0, true));
        assert_eq!(focus.update(Field::Session, halfway), (1.5, true));
        assert_eq!(
            focus.update(Field::Session, halfway + FOCUS_DURATION / 2),
            (0.75, true)
        );
        assert_eq!(
            focus.update(Field::Session, halfway + FOCUS_DURATION),
            (0.0, true)
        );
        assert_eq!(
            focus.update(Field::Session, halfway + FOCUS_DURATION),
            (0.0, false)
        );
    }

    #[test]
    #[ignore = "requires a system Fontconfig installation and a font"]
    fn centers_glyph_ink_and_clips_text_to_the_field() -> Result<()> {
        let width = 801u16;
        let height = 48u16;
        let field_width = Settings::default().field_width.get();
        let pitch = usize::from(width) * 4;
        let mut pixels = vec![0; pitch * usize::from(height)];
        let mut fonts = Fonts::load("monospace")?;
        let mut render = |text: &str| {
            pixels.fill(0);
            let mut canvas = Canvas {
                target: Target::Pixels {
                    pixels: &mut pixels,
                    pitch,
                },
                width,
                height,
                fonts: &mut fonts,
            };
            canvas.field_text(
                canvas.baseline(0),
                text,
                UiElement::User,
                255,
                field_rect(width, height, 0.0, field_width),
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
        render("Odd");
        render("Even");
        let span = render(&"W".repeat(50));
        let [left, _, width, _] = field_rect(width, height, 0.0, field_width);
        assert!(span.start as f32 > left && (span.end as f32) < left + width);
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

use crate::{
    config::{AnimationSettings, Settings},
    display::Display,
    form::{Field, Form, Prompt, SelectionSlide},
    layout::{FormLayout, CELL_HEIGHT},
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
    collections::HashMap,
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
    focus: Option<Animation>,
    alignment: HashMap<u16, [Option<FieldAnimation>; 3]>,
}

impl Drop for Screen<'_> {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

const ANIMATION_FRAME: Duration = Duration::from_millis(16);
const INPUT_TIMEOUT: Duration = Duration::from_millis(50);

struct Animation {
    from: f32,
    target: f32,
    started: Option<Instant>,
    duration: Duration,
}

impl Animation {
    fn new(target: f32, duration: Duration) -> Self {
        Self {
            from: target,
            target,
            started: None,
            duration,
        }
    }

    fn position(&self, now: Instant) -> f32 {
        self.started.map_or(self.target, |started| {
            let progress =
                (now.duration_since(started).as_secs_f32() / self.duration.as_secs_f32()).min(1.0);
            let eased = progress * progress * (3.0 - 2.0 * progress);
            self.from + (self.target - self.from) * eased
        })
    }

    fn update(&mut self, target: f32, now: Instant) -> (f32, bool) {
        let retargeted = self.target != target;
        if retargeted {
            self.from = self.position(now);
            self.target = target;
            self.started = (!self.duration.is_zero() && self.from != target).then_some(now);
        }
        let position = self.position(now);
        let changed = retargeted || self.started.is_some();
        if self
            .started
            .is_some_and(|started| now.duration_since(started) >= self.duration)
        {
            self.started = None;
        }
        (position, changed)
    }

    fn running(&self) -> bool {
        self.started.is_some()
    }
}

const PLACEHOLDER_BRIGHTNESS: f32 = 128.0;
const VALUE_BRIGHTNESS: f32 = 255.0;

#[derive(Clone, Copy, PartialEq)]
enum FieldContent {
    Placeholder,
    Choice(SelectionSlide),
    Input,
    Verifying,
}

impl FieldContent {
    fn brightness(self) -> f32 {
        if matches!(self, Self::Placeholder | Self::Verifying) {
            PLACEHOLDER_BRIGHTNESS
        } else {
            VALUE_BRIGHTNESS
        }
    }
}

struct FieldAnimation {
    content: FieldContent,
    position: Animation,
    brightness: Animation,
}

impl FieldAnimation {
    fn new(content: FieldContent, origin: f32, settings: &AnimationSettings) -> Self {
        Self {
            content,
            position: Animation::new(origin, Duration::from_millis(settings.alignment_ms.into())),
            brightness: Animation::new(
                content.brightness(),
                Duration::from_millis(settings.placeholder_fade_ms.into()),
            ),
        }
    }

    fn update(
        &mut self,
        content: FieldContent,
        origin: f32,
        now: Instant,
        settings: &AnimationSettings,
    ) -> (f32, u8) {
        if self.content != content
            && self.content != FieldContent::Verifying
            && content != FieldContent::Verifying
        {
            let (from, duration) = match content {
                FieldContent::Placeholder => (origin, 0),
                FieldContent::Choice(slide) => {
                    let offset = if slide.left {
                        -(CELL_WIDTH as f32)
                    } else {
                        CELL_WIDTH as f32
                    };
                    (origin + offset, settings.selection_ms)
                }
                FieldContent::Input | FieldContent::Verifying => (origin, settings.alignment_ms),
            };
            self.position = Animation::new(from, Duration::from_millis(duration.into()));
            let brightness = if content == FieldContent::Placeholder {
                0.0
            } else {
                VALUE_BRIGHTNESS
            };
            self.brightness = Animation::new(
                brightness,
                Duration::from_millis(settings.placeholder_fade_ms.into()),
            );
        }
        self.content = content;
        (
            self.position.update(origin, now).0,
            self.brightness.update(content.brightness(), now).0.round() as u8,
        )
    }

    fn running(&self) -> bool {
        self.position.running() || self.brightness.running()
    }
}

struct AlignmentFrame<'a> {
    fields: &'a mut [Option<FieldAnimation>; 3],
    now: Instant,
}

fn line(out: &mut Canvas, text: &str, row: i32, height: u16, element: UiElement, brightness: u8) {
    if !(0..i32::from(height)).contains(&row) {
        return;
    }
    line_at(out, text, out.baseline(row), element, brightness);
}

fn line_at(out: &mut Canvas, text: &str, baseline: i32, element: UiElement, brightness: u8) {
    let width = i32::from(out.width);
    let text = safe(text);
    let (visible, bounds) = out.measure(&text, width);
    let text_width = bounds.end - bounds.start;
    out.text(
        (width - text_width) / 2 - bounds.start,
        baseline,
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
    alignment: &mut AlignmentFrame,
) {
    let height = out.rows();
    let layout = FormLayout::new(out.width, out.height, settings);
    let cell = CELL_HEIGHT as i32;
    let panel_top = layout.panel[1] as i32;
    let panel_bottom = panel_top + layout.panel[3] as i32;
    out.panel_bounds(layout.panel);
    if panel_top >= cell {
        line_at(out, clock, panel_top - 6, UiElement::Clock, 255);
    }
    if panel_top >= 2 * cell {
        line_at(
            out,
            &settings.greeting,
            panel_top - cell - 6,
            UiElement::Greeting,
            255,
        );
    }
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
        let content = if field == Field::Password && form.verifying {
            FieldContent::Verifying
        } else if value.is_empty() {
            FieldContent::Placeholder
        } else {
            match field {
                Field::Session => FieldContent::Choice(form.session_slide),
                Field::User if form.user_edit.is_none() && !form.user_typed => {
                    FieldContent::Choice(form.user_slide)
                }
                Field::User | Field::Password => FieldContent::Input,
            }
        };
        let text = if value.is_empty() { label } else { value };
        let element = match field {
            Field::Session => UiElement::Session,
            Field::User => UiElement::User,
            Field::Password => UiElement::Password,
        };
        let text = safe(text);
        let rect = layout.field(field.row() as f32);
        let baseline = rect[1] as i32 + i32::from(settings.field_padding) + 18;
        let target = out.field_text_origin(&text, rect) as f32;
        let animation = alignment.fields[field.row()]
            .get_or_insert_with(|| FieldAnimation::new(content, target, &settings.animation));
        let (origin, brightness) =
            animation.update(content, target, alignment.now, &settings.animation);
        out.field_text(
            origin.round() as i32,
            baseline,
            &text,
            element,
            brightness,
            rect,
        );
    }

    let preview_banner = height >= 10 && preview;
    let notice_end = out.baseline(i32::from(height.saturating_sub(if preview_banner {
        3
    } else {
        2
    })));
    for (index, text) in form.notice.lines().enumerate() {
        let baseline = panel_bottom + 18 + index as i32 * cell;
        if baseline >= notice_end {
            break;
        }
        line_at(out, text, baseline, UiElement::Notice, 255);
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
            alignment: HashMap::new(),
        })
    }

    fn draw(
        &mut self,
        form: &Form,
        sessions: &[Session],
        focus: f32,
        redraw_ui: bool,
        now: Instant,
    ) -> Result<()> {
        let settings = self.settings;
        let preview = self.preview;
        let clock = &self.clock;
        let mut present = |display: &mut Display, startup: Option<&str>, redraw_ui| {
            display.draw(focus, settings, redraw_ui, |out| {
                let fields = self.alignment.entry(out.width).or_default();
                let mut alignment = AlignmentFrame { fields, now };
                paint(
                    out,
                    settings,
                    preview,
                    clock,
                    form,
                    sessions,
                    &mut alignment,
                );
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

    fn animating_fields(&self) -> bool {
        self.alignment
            .values()
            .flatten()
            .flatten()
            .any(FieldAnimation::running)
    }

    pub(crate) fn key(
        &mut self,
        form: &Form,
        sessions: &[Session],
        mut redraw: bool,
    ) -> Result<Option<KeyEvent>> {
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
                thread::sleep(INPUT_TIMEOUT);
                if form.verifying {
                    return Ok(None);
                }
                continue;
            }
            let frame_start = Instant::now();
            let target = form.focus.row() as f32;
            let duration = Duration::from_millis(self.settings.animation.focus_ms.into());
            let animation = self
                .focus
                .get_or_insert_with(|| Animation::new(target, duration));
            let (focus, moving) = animation.update(target, frame_start);
            let focus_running = animation.running();
            let modeset = self.display.needs_modeset();
            if modeset || !self.display.has_outputs() {
                self.alignment.clear();
            }
            let redraw_ui = redraw || modeset || self.animating_fields();
            if redraw_ui || moving {
                self.draw(form, sessions, focus, redraw_ui, frame_start)?;
                redraw = false;
            }
            let timeout = if focus_running || self.animating_fields() {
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
                        return Ok(Some(key))
                    }
                    Event::Resize(..) => redraw = true,
                    _ => {}
                }
            }
            if form.verifying && !redraw {
                return Ok(None);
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
        let duration = Duration::from_millis(140);
        let halfway = now + duration / 2;
        let mut focus = Animation::new(1.0, duration);
        assert_eq!(focus.update(1.0, now), (1.0, false));
        assert_eq!(focus.update(2.0, now), (1.0, true));
        assert_eq!(focus.update(0.0, halfway), (1.5, true));
        assert_eq!(focus.update(0.0, halfway + duration / 2), (0.75, true));
        assert_eq!(focus.update(0.0, halfway + duration), (0.0, true));
        assert_eq!(focus.update(0.0, halfway + duration), (0.0, false));
        let mut immediate = Animation::new(100.0, Duration::ZERO);
        assert_eq!(immediate.update(50.0, now), (50.0, true));
        assert!(!immediate.running());
    }

    #[test]
    fn first_value_snaps_to_its_position_and_later_edits_animate() {
        use FieldContent::{Input, Placeholder};

        let now = Instant::now();
        let settings = AnimationSettings::default();
        let halfway = now + Duration::from_millis(u64::from(settings.alignment_ms) / 2);
        let mut field = FieldAnimation::new(Placeholder, 100.0, &settings);
        assert_eq!(field.update(Input, 120.0, now, &settings), (120.0, 255));
        assert!(!field.running());
        assert_eq!(field.update(Input, 110.0, now, &settings), (120.0, 255));
        assert_eq!(field.update(Input, 110.0, halfway, &settings), (115.0, 255));
        assert_eq!(
            field.update(Placeholder, 100.0, halfway, &settings),
            (100.0, 0)
        );
        assert_eq!(field.update(Input, 125.0, halfway, &settings), (125.0, 255));
        assert!(!field.running());
    }

    #[test]
    fn placeholder_fades_at_its_final_position() {
        use FieldContent::{Input, Placeholder};

        let now = Instant::now();
        let settings = AnimationSettings {
            placeholder_fade_ms: 80,
            ..AnimationSettings::default()
        };
        let mut field = FieldAnimation::new(Input, 110.0, &settings);
        assert_eq!(field.update(Placeholder, 100.0, now, &settings), (100.0, 0));
        assert!(field.running());
        assert_eq!(
            field.update(
                Placeholder,
                100.0,
                now + Duration::from_millis(40),
                &settings
            ),
            (100.0, 64)
        );
        assert_eq!(
            field.update(
                Placeholder,
                100.0,
                now + Duration::from_millis(80),
                &settings
            ),
            (100.0, 128)
        );
        assert!(!field.running());

        let disabled = AnimationSettings {
            placeholder_fade_ms: 0,
            ..settings
        };
        let mut field = FieldAnimation::new(Input, 110.0, &disabled);
        assert_eq!(
            field.update(Placeholder, 100.0, now, &disabled),
            (100.0, 128)
        );
        assert!(!field.running());
    }

    #[test]
    fn choices_slide_from_each_side_without_fading() {
        use FieldContent::{Choice, Input, Placeholder};

        let now = Instant::now();
        let settings = AnimationSettings {
            selection_ms: 80,
            ..AnimationSettings::default()
        };
        let mut slide = SelectionSlide::default();
        let mut field = FieldAnimation::new(Placeholder, 100.0, &settings);
        slide.advance(false);
        assert_eq!(
            field.update(Choice(slide), 120.0, now, &settings),
            (131.0, 255)
        );
        let halfway = now + Duration::from_millis(40);
        assert_eq!(
            field.update(Choice(slide), 120.0, halfway, &settings),
            (125.5, 255)
        );
        slide.advance(true);
        assert_eq!(
            field.update(Choice(slide), 120.0, halfway, &settings),
            (109.0, 255)
        );
        assert_eq!(field.update(Input, 125.0, halfway, &settings), (125.0, 255));
        assert!(!field.running());
        assert_eq!(field.update(Input, 115.0, halfway, &settings), (125.0, 255));
        assert!(field.running());

        let disabled = AnimationSettings {
            selection_ms: 0,
            ..settings
        };
        let mut field = FieldAnimation::new(Input, 130.0, &disabled);
        assert_eq!(
            field.update(Choice(slide), 120.0, now, &disabled),
            (120.0, 255)
        );
        assert!(!field.running());
    }

    #[test]
    fn verification_animates_brightness_without_moving_the_text() {
        use FieldContent::{Input, Verifying};

        let now = Instant::now();
        let settings = AnimationSettings {
            placeholder_fade_ms: 80,
            ..AnimationSettings::default()
        };
        let half = Duration::from_millis(40);
        let mut field = FieldAnimation::new(Input, 110.0, &settings);
        assert_eq!(field.update(Verifying, 110.0, now, &settings), (110.0, 255));
        assert_eq!(
            field.update(Verifying, 110.0, now + half, &settings),
            (110.0, 192)
        );
        assert_eq!(
            field.update(Verifying, 110.0, now + half * 2, &settings),
            (110.0, 128)
        );
        assert_eq!(
            field.update(Input, 110.0, now + half * 2, &settings),
            (110.0, 128)
        );
        assert_eq!(
            field.update(Input, 110.0, now + half * 4, &settings),
            (110.0, 255)
        );
    }

    #[test]
    #[ignore = "requires a system Fontconfig installation and a font"]
    fn centers_glyph_ink_and_clips_text_to_the_field() -> Result<()> {
        let width = 801u16;
        let height = 160u16;
        let settings = Settings::default();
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
            let rect = FormLayout::new(width, height, &settings).field(0.0);
            let origin = canvas.field_text_origin(text, rect);
            canvas.field_text(
                origin,
                rect[1] as i32 + i32::from(settings.field_padding) + 18,
                text,
                UiElement::User,
                255,
                rect,
            );
            let mut columns = (0..width).filter(|&x| {
                pixels
                    .chunks_exact(pitch)
                    .any(|row| row[usize::from(x) * 4] != 0)
            });
            let left = columns.next().expect("text is visible");
            let right = columns.next_back().unwrap_or(left) + 1;
            if text.len() < 10 {
                assert!((i32::from(left) + i32::from(right) - i32::from(width)).abs() <= 1);
            }
            left..right
        };
        render("Odd");
        render("Even");
        let span = render(&"W".repeat(50));
        let [left, _, width, _] = FormLayout::new(width, height, &settings).field(0.0);
        assert!(span.start as f32 >= left);
        assert!((span.end as f32) < left + width);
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
            session_slide: Default::default(),
            user: String::new(),
            user_edit: None,
            user_typed: false,
            user_slide: Default::default(),
            answer: "test".into(),
            prompt: None,
            notice: String::new(),
            new_notice_batch: false,
            verifying: false,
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
                &mut AlignmentFrame {
                    fields: &mut Default::default(),
                    now: Instant::now(),
                },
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

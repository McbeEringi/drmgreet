use super::{
    layout::{tag, Content, Layout, Shape, CELL_HEIGHT, CELL_WIDTH},
    text::{commands::Commands, output::TextOutput, template::TextFrame},
};
use crate::Result;
use crate::{
    battery::Battery,
    config::{AnimationSettings, Entry, Settings},
    drm::{Canvas, Capture, Display, Vt},
    event_log,
    input::{self, keybinds::Action, Input, InputEvent},
    login::{
        form::{Field, Form, Prompt, SelectionSlide},
        sessions::{self, Session},
    },
    seat::SeatMode,
    ui::log as ui_log,
};
use crossterm::event::KeyEvent;
use std::{
    borrow::Cow,
    collections::HashMap,
    io,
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
    input: Input,
    display: Display,
    resized: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
    text: HashMap<u8, TextOutput>,
    commands: Commands<'a>,
    pending_command: Option<CommandConfirmation>,
    battery: Option<Battery>,
    text_uses_battery: bool,
    battery_started: bool,
    started: Instant,
    preview: bool,
    startup_time: Option<String>,
    log: String,
    log_revision: u64,
    notice: NoticeFade,
    focus: Option<Animation>,
    last_activity: Instant,
    idle_fade: Animation,
    outputs_asleep: bool,
    alignment: HashMap<(u16, u16), [Option<FieldAnimation>; 3]>,
}

const ANIMATION_FRAME: Duration = Duration::from_millis(16);
const INPUT_TIMEOUT: Duration = Duration::from_millis(50);

struct CommandConfirmation {
    id: String,
    message: String,
    deadline: Instant,
}

impl CommandConfirmation {
    fn press(
        pending: &mut Option<Self>,
        id: &str,
        message: &str,
        timeout: Duration,
        now: Instant,
    ) -> bool {
        if pending
            .take()
            .is_some_and(|previous| previous.id == id && now < previous.deadline)
        {
            return true;
        }
        *pending = Some(Self {
            id: id.into(),
            message: message.into(),
            deadline: now + timeout,
        });
        false
    }
}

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

struct NoticeFade {
    // None is the verification layer. An empty message is the placeholder layer.
    target: Option<String>,
    layers: Vec<(Option<String>, f32)>,
    animation: Animation,
}

impl NoticeFade {
    fn new(duration: Duration) -> Self {
        Self {
            target: Some(String::new()),
            layers: vec![(Some(String::new()), 1.0)],
            animation: Animation::new(1.0, duration),
        }
    }

    fn opacity(&self, text: Option<&str>, from: f32, progress: f32) -> f32 {
        let target = if text == self.target.as_deref() {
            1.0
        } else {
            0.0
        };
        from + (target - from) * progress
    }

    fn visible(&self, now: Instant) -> impl Iterator<Item = (Option<&str>, u8)> {
        let progress = self.animation.position(now);
        self.layers.iter().filter_map(move |(text, from)| {
            let opacity = (self.opacity(text.as_deref(), *from, progress) * 255.0).round() as u8;
            // Keep the incoming text in the layout even at the start of its fade.
            (opacity != 0 || text.as_deref() == self.target.as_deref())
                .then_some((text.as_deref(), opacity))
        })
    }

    fn update(&mut self, text: Option<&str>, now: Instant) -> bool {
        let changed = self.target.as_deref() != text;
        if changed {
            self.layers = self
                .visible(now)
                .filter(|(_, opacity)| *opacity != 0)
                .map(|(text, opacity)| (text.map(str::to_owned), f32::from(opacity) / 255.0))
                .collect();
            self.target = text.map(str::to_owned);
            if !self
                .layers
                .iter()
                .any(|(layer, _)| layer.as_deref() == text)
            {
                self.layers.push((self.target.clone(), 0.0));
            }
            self.animation = Animation::new(0.0, self.animation.duration);
        }
        let (_, redraw) = self.animation.update(1.0, now);
        if redraw && !self.animation.running() {
            self.layers
                .retain(|(text, _)| text.as_deref() == self.target.as_deref());
        }
        changed || redraw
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

fn field_rows<'a>(form: &'a Form, sessions: &'a [Session]) -> [(&'a str, Cow<'a, str>); 3] {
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
                form.masked_answer.as_str()
            } else {
                form.answer.as_str()
            };
            (label, value)
        }
        Some(Prompt::Notice) => ("Response", "Press Enter to continue"),
        None => ("Password", form.masked_answer.as_str()),
    };
    [
        (
            "Session",
            if let Some(draft) = &form.session_edit {
                Cow::Borrowed(draft)
            } else if let Some(args) = &form.session_command {
                Cow::Owned(sessions::display_command(args))
            } else {
                Cow::Borrowed(form.session.map_or("", |index| &sessions[index].name))
            },
        ),
        (
            "User",
            Cow::Borrowed(form.user_edit.as_deref().unwrap_or(&form.user)),
        ),
        (auth_label, Cow::Borrowed(auth_value)),
    ]
}

fn paint(
    out: &mut Canvas,
    settings: &Settings,
    layout: &Layout,
    focus: Shape,
    form: &Form,
    rows: &[(&str, Cow<'_, str>); 3],
    alignment: &mut AlignmentFrame,
) {
    out.paint_pixel_background(layout, focus);
    for panel in &layout.panels {
        out.region(panel.shape, panel.tag);
        for entry in &panel.entries {
            if !matches!(entry.content, Content::Separator(_)) {
                out.region(entry.shape, entry.tag);
            }
            let rect = entry.shape.rect;
            let [left, top, width, height] = rect.map(|value| value as i32);
            let baseline = top + panel.padding + 18;
            let padding = panel.padding.min(width / 2);
            let available = width - 2 * padding;
            let cell = CELL_HEIGHT as i32;
            let lines = ((height - 2 * panel.padding) / cell).max(0) as usize;
            let mut draw_line = |row: usize, line: &str, brightness| {
                let safe = safe(line);
                let (line, ink) = out.measure(&safe, available);
                let x = left + padding + panel.align.offset(available - (ink.end - ink.start))
                    - ink.start;
                out.entry_text(x, baseline + row as i32 * cell, line, brightness, rect);
            };
            match entry.content {
                Content::Text(..) => {
                    for (row, line) in entry.text_lines.iter().enumerate() {
                        draw_line(row, line, 255);
                    }
                }
                Content::Notice(ref notice) => {
                    for (text, brightness) in notice.layers() {
                        if brightness != 0 {
                            for (row, line) in text.lines().take(lines).enumerate() {
                                draw_line(row, line, brightness);
                            }
                        }
                    }
                }
                Content::Separator(_) => out.separator(entry.shape, entry.tag),
                Content::Field(field) => {
                    let (label, value) = &rows[field.row()];
                    let placeholder =
                        value.is_empty() && (field != Field::Password || form.answer.is_empty());
                    let content = if field == Field::Password && form.verifying {
                        FieldContent::Verifying
                    } else if placeholder {
                        FieldContent::Placeholder
                    } else {
                        match field {
                            Field::Session
                                if form.session_edit.is_none()
                                    && form.session_command.is_none() =>
                            {
                                FieldContent::Choice(form.session_slide)
                            }
                            Field::User if form.user_edit.is_none() && !form.user_typed => {
                                FieldContent::Choice(form.user_slide)
                            }
                            Field::Session | Field::User | Field::Password => FieldContent::Input,
                        }
                    };
                    let text = safe(if placeholder { label } else { value });
                    let target =
                        out.field_text_origin(&text, rect, panel.padding, panel.align) as f32;
                    let animation = alignment.fields[field.row()].get_or_insert_with(|| {
                        FieldAnimation::new(content, target, &settings.animation)
                    });
                    let (origin, brightness) =
                        animation.update(content, target, alignment.now, &settings.animation);
                    out.entry_text(origin.round() as i32, baseline, &text, brightness, rect);
                }
            }
        }
    }
}

impl<'a> Screen<'a> {
    pub(crate) fn open(
        settings: &'a Settings,
        started: Instant,
        preview: bool,
        seat_mode: SeatMode,
    ) -> Result<Self> {
        let stopping = Arc::new(AtomicBool::new(false));
        for signal in [
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGINT,
            signal_hook::consts::SIGHUP,
        ] {
            signal_hook::flag::register(signal, stopping.clone())?;
        }
        let resized = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(libc::SIGWINCH, resized.clone())?;
        let vt = Vt::open(seat_mode).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("could not acquire the controlling Linux VT: {error}"),
            )
        })?;
        event_log::log(format_args!("VT acquired and terminal raw mode enabled"));
        let (input, display) = thread::scope(|scope| -> Result<_> {
            let system_layout = scope.spawn(input::system_layout);
            let seat = vt.seat().cloned();
            let devices = Input::open_devices(seat.clone())?;
            let display = Display::open(settings, vt)?;
            let system_layout = system_layout
                .join()
                .map_err(|_| "system XKB lookup panicked")?;
            let input = Input::new(devices, seat, &settings.keyboard, system_layout)?;
            Ok((input, display))
        })?;
        let uses_battery = settings
            .panel
            .iter()
            .flat_map(|panel| &panel.entry)
            .any(|entry| {
                matches!(entry, Entry::Text(_, _, Some(condition)) if condition.uses_battery())
                    || matches!(entry, Entry::Text(template, ..) if template.uses_battery())
            });
        Ok(Self {
            settings,
            display,
            input,
            resized,
            stopping,
            text: HashMap::new(),
            commands: Commands::new(settings),
            pending_command: None,
            battery: None,
            text_uses_battery: uses_battery,
            battery_started: false,
            started,
            preview,
            startup_time: None,
            log: String::new(),
            log_revision: 0,
            notice: NoticeFade::new(Duration::from_millis(
                settings.animation.notice_fade_ms.into(),
            )),
            focus: None,
            last_activity: Instant::now(),
            idle_fade: Animation::new(
                1.0,
                Duration::from_millis(settings.animation.image_fade_ms.into()),
            ),
            outputs_asleep: false,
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
        capture: bool,
    ) -> Result<Option<Capture>> {
        let settings = self.settings;
        let text = &self.text;
        let time = now.duration_since(self.started).as_secs_f32();
        let notice: Vec<_> = self.notice.visible(now).collect();
        let rows = field_rows(form, sessions);
        let captured = self.display.draw(
            focus,
            redraw_ui,
            time,
            capture,
            |size, fonts| {
                Layout::new(
                    size,
                    settings,
                    |id| text.get(&id).map_or("", TextOutput::displayed),
                    &notice,
                    std::array::from_fn(|index| (rows[index].0, rows[index].1.as_ref())),
                    |line, max_width| {
                        let (fitted, ink) = fonts.measure(line, max_width);
                        (fitted.len(), ink.end - ink.start)
                    },
                )
            },
            |out, layout, focus| {
                let fields = self.alignment.entry((out.width, out.height)).or_default();
                let mut alignment = AlignmentFrame { fields, now };
                paint(out, settings, layout, focus, form, &rows, &mut alignment);
            },
        )?;
        if self.startup_time.is_none() && self.display.has_outputs() {
            self.startup_time = Some(self.started.elapsed().as_millis().to_string());
            self.last_activity = Instant::now();
        }
        Ok(captured)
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
        form: &mut Form,
        sessions: &[Session],
        mut redraw: bool,
    ) -> Result<Option<KeyEvent>> {
        let mut waking = false;
        loop {
            if self.stopping.load(Ordering::Relaxed) {
                return Err("interrupted".into());
            }
            redraw |= self.resized.swap(false, Ordering::Relaxed);
            let display_active = self
                .display
                .update(|active| self.input.set_active(active))?;
            if display_active && !self.outputs_asleep && self.startup_time.is_some() {
                let fade_duration =
                    Duration::from_millis(self.settings.animation.image_fade_ms.into());
                redraw |= self.display.poll_background(fade_duration);
            }
            let messages = ui_log::take();
            if !messages.is_empty() {
                ui_log::prepend(&mut self.log, &messages);
                self.log_revision = self.log_revision.wrapping_add(1);
            }
            if let Some(notice) = self.commands.update(self.startup_time.as_deref()) {
                form.new_notice_batch = true;
                form.add_notice(&notice);
                redraw = true;
            }
            let mut text_frame = TextFrame::new(self.startup_time.as_deref());
            text_frame.commands = Some(&self.commands);
            text_frame.preview = self.preview;
            text_frame.keybinds = Some(&self.settings.keybinds);
            text_frame.log = &self.log;
            text_frame.log_revision = self.log_revision;
            text_frame.battery_settings = Some(&self.settings.battery);
            if !self.battery_started && (self.text_uses_battery || self.display.uses_battery()) {
                self.battery_started = true;
                match Battery::start(self.settings.battery.device.clone()) {
                    Ok(battery) => self.battery = Some(battery),
                    Err(error) => {
                        ui_log::report(format!("drmgreet: could not start UPower reader: {error}"))
                    }
                }
            }
            if let Some(battery) = &self.battery {
                text_frame.battery = battery.reading();
            }
            let battery_changed = self.display.update_battery(text_frame.battery);
            for (panel, style) in self.settings.panel.iter().enumerate() {
                for (entry, settings) in style.entry.iter().enumerate() {
                    if let Entry::Text(settings, _, visible_if) = settings {
                        let id = tag((panel + 1) as u8, (entry + 1) as u8);
                        let changed = self.text.entry(id).or_default().update_entry(
                            settings,
                            visible_if.as_ref(),
                            &text_frame,
                        );
                        redraw |= changed;
                    }
                }
            }
            if !display_active {
                self.last_activity = Instant::now();
                self.outputs_asleep = false;
                self.pending_command = None;
                thread::sleep(INPUT_TIMEOUT);
                if form.verifying {
                    return Ok(None);
                }
                continue;
            }
            let frame_start = Instant::now();
            if self
                .pending_command
                .as_ref()
                .is_some_and(|command| frame_start >= command.deadline)
            {
                self.pending_command = None;
            }
            let notice = if let Some(command) = &self.pending_command {
                Some(command.message.as_str())
            } else if form.verifying && (form.new_notice_batch || form.notice.is_empty()) {
                None
            } else {
                Some(form.notice.as_str())
            };
            redraw |= self.notice.update(notice, frame_start);
            let target = form.focus.row() as f32;
            let duration = Duration::from_millis(self.settings.animation.focus_ms.into());
            let animation = self
                .focus
                .get_or_insert_with(|| Animation::new(target, duration));
            let (focus, moving) = animation.update(target, frame_start);
            let focus_running = animation.running();
            let idle_deadline = (self.settings.idle_display_off != 0
                && self.display.has_outputs()
                && self.startup_time.is_some())
            .then(|| {
                self.last_activity + Duration::from_secs(self.settings.idle_display_off.into())
            });
            let idle = idle_deadline.is_some_and(|deadline| frame_start >= deadline);
            let (opacity, fading) = self
                .idle_fade
                .update(if idle || waking { 0.0 } else { 1.0 }, frame_start);
            self.display.idle_image_opacity = opacity;
            let modeset = self.display.needs_modeset();
            if modeset || !self.display.has_outputs() {
                self.alignment.clear();
            }
            let redraw_ui = redraw || modeset || self.animating_fields();
            let shader_animated = self.display.shader_animated();
            let measuring_startup = self.startup_time.is_none();
            if !self.outputs_asleep {
                if redraw_ui || moving || shader_animated || fading || battery_changed {
                    self.draw(form, sessions, focus, redraw_ui, frame_start, false)?;
                    redraw = false;
                }
                // Start the fade on the next frame, after KMS has restored scanout.
                if waking {
                    waking = false;
                    self.last_activity = Instant::now();
                    continue;
                }
                if idle && opacity == 0.0 && !self.idle_fade.running() {
                    self.display.turn_off_outputs()?;
                    self.outputs_asleep = true;
                    self.pending_command = None;
                }
            }
            let timeout = if self.outputs_asleep {
                INPUT_TIMEOUT
            } else if measuring_startup && self.startup_time.is_some() {
                Duration::ZERO
            } else if shader_animated
                || focus_running
                || self.idle_fade.running()
                || self.animating_fields()
                || self.notice.animation.running()
            {
                ANIMATION_FRAME
                    .saturating_sub(frame_start.elapsed())
                    .max(Duration::from_millis(1))
            } else {
                INPUT_TIMEOUT
            };
            let timeout = match idle_deadline.filter(|_| !idle) {
                Some(deadline) => timeout.min(deadline.saturating_duration_since(Instant::now())),
                None => timeout,
            };
            if let Some(event) = self.input.read(timeout)? {
                self.last_activity = Instant::now();
                if std::mem::take(&mut self.outputs_asleep) {
                    waking = self.settings.animation.image_fade_ms != 0;
                    redraw = true;
                    continue;
                }
                let InputEvent::Key(key) = event else {
                    continue;
                };
                let action = self.settings.keybinds.action(key);
                if let Some(Action::Command(id)) = action {
                    let confirm = self.settings.commands[&id].confirm.as_ref();
                    if let Some(confirm) = confirm {
                        redraw = true;
                        if !CommandConfirmation::press(
                            &mut self.pending_command,
                            &id,
                            &confirm.prompt,
                            Duration::from_secs(confirm.seconds.into()),
                            Instant::now(),
                        ) {
                            continue;
                        }
                    } else {
                        redraw |= self.pending_command.take().is_some();
                    }
                    if self.preview {
                        if confirm.is_some() {
                            form.new_notice_batch = true;
                            form.add_notice(&format!("Preview: command {id} requested."));
                        }
                    } else {
                        self.commands.trigger(&id);
                    }
                } else if action == Some(Action::Capture) {
                    let result = self
                        .draw(form, sessions, focus, true, Instant::now(), true)?
                        .ok_or_else(|| io::Error::other("no active display"))
                        .and_then(|image| image.save(&self.settings.capture.path));
                    let notice = match result {
                        Ok(path) => self.settings.capture.notice.replace("{}", &path),
                        Err(error) => format!("Capture failed: {error}"),
                    };
                    if !notice.is_empty() {
                        form.new_notice_batch = true;
                        form.add_notice(&notice);
                        redraw = true;
                    }
                } else {
                    if action == Some(Action::Cancel) {
                        self.pending_command = None;
                    }
                    return Ok(Some(key));
                }
            }
            if form.verifying && (!redraw || self.outputs_asleep) {
                return Ok(None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drm::{Fonts, Target};

    #[test]
    fn command_confirmation_requires_the_same_command_before_deadline() {
        let now = Instant::now();
        let mut pending = None;
        let press = |pending: &mut Option<CommandConfirmation>, id, elapsed| {
            CommandConfirmation::press(
                pending,
                id,
                "Again",
                Duration::from_secs(3),
                now + Duration::from_secs(elapsed),
            )
        };
        assert!(!press(&mut pending, "shutdown", 0));
        assert!(!press(&mut pending, "reboot", 1));
        assert!(!press(&mut pending, "reboot", 4));
        assert!(press(&mut pending, "reboot", 6));
        assert!(pending.is_none());
    }

    #[test]
    fn empty_notice_layer_crossfades_as_the_placeholder() {
        let now = Instant::now();
        let duration = Duration::from_millis(120);
        let mut notice = NoticeFade::new(duration);
        assert_eq!(notice.visible(now).collect::<Vec<_>>(), [(Some(""), 255)]);
        notice.update(Some("Error"), now);
        assert_eq!(
            notice.visible(now + duration / 2).collect::<Vec<_>>(),
            [(Some(""), 128), (Some("Error"), 128)]
        );
        let cleared = now + duration;
        notice.update(Some(""), cleared);
        assert_eq!(
            notice.visible(cleared + duration / 2).collect::<Vec<_>>(),
            [(Some("Error"), 128), (Some(""), 128)]
        );
    }

    #[test]
    fn verification_layer_crossfades_into_an_authentication_notice() {
        let now = Instant::now();
        let duration = Duration::from_millis(120);
        let mut notice = NoticeFade::new(duration);
        assert!(notice.update(None, now));
        assert_eq!(
            notice.visible(now + duration / 2).collect::<Vec<_>>(),
            [(Some(""), 128), (None, 128)]
        );
        let reply = now + duration;
        assert!(notice.update(Some("Incorrect password"), reply));
        assert_eq!(
            notice.visible(reply + duration / 2).collect::<Vec<_>>(),
            [(None, 128), (Some("Incorrect password"), 128)]
        );
    }

    #[test]
    fn crossfades_notice_changes_and_preserves_an_interrupted_transition() {
        let now = Instant::now();
        let duration = Duration::from_millis(120);
        let mut notice = NoticeFade::new(duration);
        let visible = |notice: &NoticeFade, now| {
            notice
                .visible(now)
                .filter_map(|(text, opacity)| {
                    text.filter(|text| !text.is_empty())
                        .map(|text| (text.to_owned(), opacity))
                })
                .collect::<Vec<_>>()
        };
        assert!(notice.update(Some("Preview"), now));
        let change = now + duration;
        assert!(notice.update(Some("Incorrect password"), change));
        let midway = change + duration / 2;
        assert_eq!(
            visible(&notice, midway),
            [("Preview".into(), 128), ("Incorrect password".into(), 128)]
        );
        assert!(notice.update(Some(""), midway));
        assert_eq!(
            visible(&notice, midway + duration / 2),
            [("Preview".into(), 64), ("Incorrect password".into(), 64)]
        );
        assert!(notice.update(Some(""), midway + duration));
        assert!(visible(&notice, midway + duration).is_empty());
        assert!(!notice.animation.running());
    }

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
            let rect = Layout::new(
                (width, height),
                &settings,
                |_| "",
                &[],
                [("", ""); 3],
                |line, _| (line.len(), 0),
            )
            .focus(0.0)
            .rect;
            let origin = canvas.field_text_origin(
                text,
                rect,
                i32::from(settings.panel[0].padding),
                settings.panel[0].align,
            );
            canvas.entry_text(
                origin,
                rect[1] as i32 + i32::from(settings.panel[0].padding) + 18,
                text,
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
        let [left, _, width, _] = Layout::new(
            (width, height),
            &settings,
            |_| "",
            &[],
            [("", ""); 3],
            |line, _| (line.len(), 0),
        )
        .focus(0.0)
        .rect;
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
            session_command: None,
            session_edit: None,
            session_picked: false,
            session_slide: Default::default(),
            user: String::new(),
            user_edit: None,
            user_typed: false,
            user_slide: Default::default(),
            answer: "test".into(),
            masked_answer: "****".into(),
            prompt: None,
            notice: String::new(),
            new_notice_batch: false,
            verifying: false,
        };
        let sessions = sessions::load(true, None);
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
                &Layout::new(
                    (width, height),
                    &settings,
                    |tag| {
                        if tag == 0x11 {
                            "Welcome back!\n2026-12-29 00:00"
                        } else {
                            ""
                        }
                    },
                    &[(Some(form.notice.as_str()), 255)],
                    [("", ""); 3],
                    |line, _| (line.len(), 0),
                ),
                Shape {
                    rect: [0.0; 4],
                    radius: 0.0,
                },
                form,
                &field_rows(form, &sessions),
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
        form.clear_answer();
        assert_ne!(after_selection, render(&form));
        let placeholder = render(&form);
        form.push_answer('x', &[]);
        assert_eq!(field_rows(&form, &sessions)[2].1, "");
        assert_ne!(placeholder, render(&form));
        assert!(form.pop_answer());
        assert_eq!(placeholder, render(&form));

        let candidates = ['○', '●', '◐'];
        form.push_answer('x', &candidates);
        let first = form.masked_answer.clone();
        assert!(first.chars().all(|ch| candidates.contains(&ch)));
        assert_eq!(first.chars().count(), 1);
        form.push_answer('y', &candidates);
        assert!(form.masked_answer.starts_with(&first));
        assert_eq!(form.masked_answer.chars().count(), 2);
        form.verifying = true;
        assert_eq!(field_rows(&form, &sessions)[2].1, form.masked_answer);
        assert!(form.pop_answer());
        assert_eq!(form.masked_answer, first);

        form.prompt = Some(Prompt::Text {
            label: "Response".into(),
            secret: false,
        });
        assert_eq!(field_rows(&form, &sessions)[2].1, "x");
        Ok(())
    }
}

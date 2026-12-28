use crate::{
    config::Settings,
    form::{Field, Form, Prompt},
    sessions::Session,
    Result,
};
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind},
    execute, queue, style, terminal,
};
use rustix::event::{poll, PollFd, PollFlags};
use std::{
    io::{self, Write},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

fn safe(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

pub(crate) struct Screen<'a> {
    settings: &'a Settings,
    stopping: Arc<AtomicBool>,
    clock: String,
    clock_updated: Option<Instant>,
}

impl Drop for Screen<'_> {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            cursor::Show,
            terminal::Clear(terminal::ClearType::All),
            cursor::MoveTo(0, 0),
            terminal::LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

fn line(
    out: &mut impl Write,
    text: &str,
    row: i32,
    height: u16,
    width: u16,
    centered: bool,
) -> io::Result<()> {
    if !(0..i32::from(height)).contains(&row) || width < 2 {
        return Ok(());
    }
    let limit = if centered {
        width - 1
    } else {
        width.saturating_sub(2).min(40)
    };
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
    let x = (width - if centered { cells } else { limit }) / 2;
    queue!(out, cursor::MoveTo(x, row as u16), style::Print(visible))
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
        terminal::enable_raw_mode()?;
        let screen = Self {
            settings,
            stopping,
            clock: String::new(),
            clock_updated: None,
        };
        execute!(io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)?;
        Ok(screen)
    }

    fn draw(&self, form: &Form, sessions: &[Session]) -> Result<()> {
        let (width, height) = terminal::size()?;
        let middle = i32::from(height) / 2;
        let mut out = io::stdout().lock();
        queue!(out, terminal::Clear(terminal::ClearType::All))?;
        line(
            &mut out,
            &self.settings.greeting,
            middle - 4,
            height,
            width,
            true,
        )?;
        line(&mut out, &self.clock, middle - 3, height, width, true)?;
        let rows = [
            (
                Field::Session,
                "Session",
                form.session
                    .map_or("Choose a session", |index| &sessions[index].name)
                    .into(),
            ),
            (
                Field::User,
                "User",
                form.user_edit
                    .as_deref()
                    .unwrap_or(if form.user.is_empty() {
                        "Choose or type a user"
                    } else {
                        &form.user
                    })
                    .into(),
            ),
            match &form.prompt {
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
                    let answer = if *secret {
                        "*".repeat(form.answer.chars().count())
                    } else {
                        form.answer.clone()
                    };
                    (Field::Password, label, answer)
                }
                Some(Prompt::Notice) => (
                    Field::Password,
                    "Response",
                    "Press Enter to continue".into(),
                ),
                None if form.retry => (Field::Password, "Password", "Press Enter to retry".into()),
                None if form.focus == Field::Password && form.session.is_none() => {
                    (Field::Password, "Password", "Choose a session first".into())
                }
                None if form.focus == Field::Password && form.user.is_empty() => {
                    (Field::Password, "Password", "Choose a user first".into())
                }
                None => (Field::Password, "Password", String::new()),
            },
        ];
        for (index, (field, label, value)) in rows.into_iter().enumerate() {
            let marker = if form.focus == field { '>' } else { ' ' };
            let title = if value.is_empty() {
                String::new()
            } else {
                format!(" {value}")
            };
            line(
                &mut out,
                &format!("{marker} {label}:{title}"),
                middle - 1 + index as i32,
                height,
                width,
                false,
            )?;
        }

        for (index, text) in form.notice.lines().enumerate() {
            line(
                &mut out,
                text,
                middle + 3 + index as i32,
                height.saturating_sub(2),
                width,
                true,
            )?;
        }
        if height >= 8 && self.settings.state.is_none() {
            line(
                &mut out,
                "Preview: demo password is demo",
                i32::from(height) - 2,
                height,
                width,
                true,
            )?;
        }
        if height >= 6 {
            line(
                &mut out,
                "Tab / Up / Down: focus   Left / Right: choose   Enter: next",
                i32::from(height) - 1,
                height,
                width,
                true,
            )?;
        }
        out.flush()?;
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
            if redraw {
                self.draw(form, sessions)?;
                redraw = false;
            }
            if event::poll(Duration::from_millis(250))? {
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

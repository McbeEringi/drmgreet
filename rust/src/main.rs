use crossterm::{cursor, event, execute, queue, style, terminal};
use event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::{fs::OpenOptionsExt, net::UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Settings {
    greeting: String,
    time_format: String,
    default_session: String,
    state: Option<PathBuf>,
}

impl Settings {
    fn load(preview: bool) -> Result<Self> {
        let state = if preview {
            None
        } else {
            Some(
                env::var_os("GREETER_STATE")
                    .map(PathBuf::from)
                    .or_else(|| {
                        let cache =
                            env::var_os("XDG_CACHE_HOME")
                                .map(PathBuf::from)
                                .or_else(|| {
                                    env::var_os("HOME")
                                        .map(|home| PathBuf::from(home).join(".cache"))
                                })?;
                        Some(cache.join("minimal-greeter/state.json"))
                    })
                    .ok_or("set GREETER_STATE or HOME")?,
            )
        };
        Ok(Self {
            greeting: env::var("GREETER_GREETING").unwrap_or_else(|_| "Welcome back!".into()),
            time_format: env::var("GREETER_TIME_FORMAT").unwrap_or_else(|_| "%F %R".into()),
            default_session: env::var("GREETER_DEFAULT_SESSION")
                .unwrap_or_else(|_| "hyprland".into()),
            state,
        })
    }
}

#[derive(Default, Deserialize, Serialize)]
struct State {
    last_user: String,
    sessions: HashMap<String, String>,
}

impl State {
    fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        let result = (|| {
            serde_json::to_writer(&mut file, self)?;
            drop(file);
            fs::rename(&temp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
}

#[derive(PartialEq)]
struct Session {
    id: String,
    name: String,
    argv: Vec<String>,
    desktop: String,
}

// Parse the common desktop-entry Exec syntax without invoking a shell.
fn exec_args(command: &str, name: &str, path: &Path, icon: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut active = false;
    let mut quoted = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                active = true;
            }
            '\\' => {
                word.push(chars.next()?);
                active = true;
            }
            c if c.is_ascii_whitespace() && !quoted => {
                if active {
                    words.push(std::mem::take(&mut word));
                    active = false;
                }
            }
            c => {
                word.push(c);
                active = true;
            }
        }
    }
    if quoted {
        return None;
    }
    if active {
        words.push(word);
    }
    let mut argv = Vec::new();
    for word in words {
        match word.as_str() {
            "%f" | "%F" | "%u" | "%U" => {}
            "%c" => argv.push(name.into()),
            "%k" => argv.push(path.to_str()?.into()),
            "%i" if icon.is_empty() => {}
            "%i" => argv.extend(["--icon".into(), icon.into()]),
            _ => {
                let arg = word.replace("%%", "\0");
                if arg.contains('%') {
                    return None;
                }
                argv.push(arg.replace('\0', "%"));
            }
        }
    }
    argv.first().filter(|arg| !arg.is_empty())?;
    Some(argv)
}

fn read_sessions() -> Vec<Session> {
    let dirs = env::var("GREETER_SESSION_DIRS").unwrap_or_else(|_| {
        env::var("XDG_DATA_DIRS")
            .unwrap_or_else(|_| "/usr/local/share:/usr/share".into())
            .split(':')
            .filter(|dir| !dir.is_empty())
            .map(|dir| format!("{dir}/wayland-sessions"))
            .collect::<Vec<_>>()
            .join(":")
    });
    let mut sessions = Vec::<Session>::new();
    for dir in env::split_paths(&dirs).filter(|dir| !dir.as_os_str().is_empty()) {
        let Ok(files) = fs::read_dir(dir) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if sessions.iter().any(|s| s.id == id) {
                continue;
            }
            let Ok(data) = fs::read_to_string(&path) else {
                continue;
            };
            let values: HashMap<_, _> = data
                .lines()
                .map(str::trim)
                .skip_while(|line| *line != "[Desktop Entry]")
                .skip(1)
                .take_while(|line| !line.starts_with('['))
                .filter(|line| !line.starts_with('#'))
                .filter_map(|line| line.split_once('='))
                .collect();
            if values.get("Hidden") == Some(&"true") || values.get("NoDisplay") == Some(&"true") {
                continue;
            }
            let name = values.get("Name").copied().unwrap_or(id);
            let decode = |value: &str| {
                let mut out = String::new();
                let mut chars = value.chars();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        match chars.next() {
                            Some('s') => out.push(' '),
                            Some('n') => out.push('\n'),
                            Some('t') => out.push('\t'),
                            Some('r') => out.push('\r'),
                            Some('\\') => out.push('\\'),
                            Some(other) => {
                                out.push('\\');
                                out.push(other);
                            }
                            None => out.push('\\'),
                        }
                    } else {
                        out.push(c);
                    }
                }
                out
            };
            let name = decode(name);
            let Some(argv) = values.get("Exec").and_then(|cmd| {
                exec_args(
                    &decode(cmd),
                    &name,
                    &path,
                    values.get("Icon").unwrap_or(&""),
                )
            }) else {
                continue;
            };
            sessions.push(Session {
                id: id.into(),
                name,
                argv,
                desktop: values
                    .get("DesktopNames")
                    .unwrap_or(&"")
                    .trim_end_matches(';')
                    .replace(';', ":"),
            });
        }
    }
    sessions.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    sessions
}

fn users() -> Vec<String> {
    let Ok(output) = Command::new("getent").arg("passwd").output() else {
        return Vec::new();
    };
    let data = String::from_utf8_lossy(&output.stdout);
    let mut users: Vec<_> = data
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            let uid = fields.nth(1)?.parse::<u32>().ok()?;
            (1000..=60000).contains(&uid).then(|| name.to_owned())
        })
        .collect();
    users.sort();
    users.dedup();
    users
}

fn request(socket: &mut UnixStream, message: Value) -> Result<Value> {
    let payload = serde_json::to_vec(&message)?;
    socket.write_all(&u32::try_from(payload.len())?.to_ne_bytes())?;
    socket.write_all(&payload)?;
    let mut size = [0; 4];
    socket.read_exact(&mut size)?;
    let size = u32::from_ne_bytes(size) as usize;
    if size > 1024 * 1024 {
        return Err("greetd response is too large".into());
    }
    let mut payload = vec![0; size];
    socket.read_exact(&mut payload)?;
    Ok(serde_json::from_slice(&payload)?)
}

fn safe(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Session,
    User,
    Password,
}

impl Field {
    fn step(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::Session, true) | (Self::Password, false) => Self::User,
            (Self::User, true) | (Self::Session, false) => Self::Password,
            (Self::Password, true) | (Self::User, false) => Self::Session,
        }
    }
}

enum Prompt {
    Text { label: String, secret: bool },
    Notice,
}

struct Form {
    focus: Field,
    session: Option<usize>,
    session_picked: bool,
    user: String,
    user_edit: Option<String>,
    answer: String,
    prompt: Option<Prompt>,
    notice: String,
    retry: bool,
}

impl Form {
    fn change_user(
        &mut self,
        user: String,
        send: &mut impl FnMut(Value) -> Result<Value>,
    ) -> Result<()> {
        if self.user != user {
            self.cancel(send)?;
            self.user = user;
        }
        Ok(())
    }

    fn cancel(&mut self, send: &mut impl FnMut(Value) -> Result<Value>) -> Result<()> {
        if self.prompt.take().is_some() {
            send(json!({"type":"cancel_session"}))?;
        }
        self.answer.clear();
        self.notice.clear();
        self.retry = false;
        Ok(())
    }

    fn show_prompt(&mut self, reply: &Value) -> Result<()> {
        let message = reply["auth_message"].as_str().unwrap_or("").trim_end();
        self.prompt = Some(match reply["auth_message_type"].as_str() {
            Some("info" | "error") => {
                self.notice = message.into();
                Prompt::Notice
            }
            Some(kind @ ("secret" | "visible")) => {
                let (notice, label) = message.rsplit_once('\n').unwrap_or(("", message));
                self.notice = notice.into();
                Prompt::Text {
                    label: label.trim_end_matches(':').into(),
                    secret: kind == "secret",
                }
            }
            _ => return Err("unknown PAM message type".into()),
        });
        Ok(())
    }
}

struct Screen<'a> {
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

impl Screen<'_> {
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

    fn key(&mut self, form: &Form, sessions: &[Session]) -> Result<KeyEvent> {
        let mut redraw = true;
        loop {
            if self.stopping.load(Ordering::Relaxed) {
                return Err("interrupted".into());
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

fn cycle(current: Option<usize>, count: usize, forward: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some(match (current, forward) {
        (None, true) => 0,
        (None, false) | (Some(0), false) => count - 1,
        (Some(index), false) => index - 1,
        (Some(index), true) => (index + 1) % count,
    })
}

fn login(
    screen: &mut Screen,
    mut send: impl FnMut(Value) -> Result<Value>,
    sessions: &[Session],
    mut state: State,
) -> Result<()> {
    let accounts = if screen.settings.state.is_none() {
        vec!["demo".into(), "guest".into()]
    } else {
        users()
    };
    let default_session = sessions
        .iter()
        .position(|s| s.id.eq_ignore_ascii_case(&screen.settings.default_session));
    let preferred = |user: &str| {
        state
            .sessions
            .get(user)
            .and_then(|id| sessions.iter().position(|session| &session.id == id))
            .or(default_session)
    };
    let mut form = Form {
        focus: if state.last_user.is_empty() {
            Field::User
        } else if preferred(&state.last_user).is_none() {
            Field::Session
        } else {
            Field::Password
        },
        session: preferred(&state.last_user),
        session_picked: false,
        user: state.last_user.clone(),
        user_edit: None,
        answer: String::new(),
        prompt: None,
        notice: String::new(),
        retry: false,
    };
    let mut reply = None;
    loop {
        if form.focus == Field::Password
            && form.prompt.is_none()
            && !form.retry
            && reply.is_none()
            && form.session.is_some()
            && !form.user.is_empty()
        {
            reply = Some(send(json!({"type":"create_session","username":form.user}))?);
        }
        if let Some(mut reply) = reply.take() {
            if reply["type"] == "success" {
                let session = &sessions[form.session.ok_or("missing session")?];
                let mut env = vec![
                    "XDG_SESSION_TYPE=wayland".into(),
                    format!("XDG_SESSION_DESKTOP={}", session.id),
                ];
                if !session.desktop.is_empty() {
                    env.push(format!("XDG_CURRENT_DESKTOP={}", session.desktop));
                }
                reply = send(json!({"type":"start_session","cmd":session.argv,"env":env}))?;
                if reply["type"] == "success" {
                    if let Some(path) = &screen.settings.state {
                        state.last_user = form.user;
                        state
                            .sessions
                            .insert(state.last_user.clone(), session.id.clone());
                        if let Err(error) = state.save(path) {
                            eprintln!("could not remember session: {error}");
                        }
                    }
                    return Ok(());
                }
                if reply["type"] != "error" {
                    return Err("unexpected start_session response".into());
                }
            }
            match reply["type"].as_str() {
                Some("auth_message") => form.show_prompt(&reply)?,
                Some("error") => {
                    send(json!({"type":"cancel_session"}))?;
                    form.notice = reply["description"]
                        .as_str()
                        .unwrap_or("Login failed.")
                        .into();
                    form.retry = true;
                }
                _ => return Err("unexpected greetd response".into()),
            }
        }

        let key = match screen.key(&form, sessions) {
            Ok(key) => key,
            Err(error) => {
                let _ = form.cancel(&mut send);
                return Err(error);
            }
        };
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let next = match key.code {
            KeyCode::Char('c') if control => {
                form.cancel(&mut send)?;
                return Err("interrupted".into());
            }
            KeyCode::Char('s') if control => Some(Field::Session),
            KeyCode::Esc => {
                if form.user_edit.take().is_none() {
                    form.cancel(&mut send)?;
                }
                Some(Field::User)
            }
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                Some(form.focus.step(false))
            }
            KeyCode::Up | KeyCode::BackTab => Some(form.focus.step(false)),
            KeyCode::Down | KeyCode::Tab => Some(form.focus.step(true)),
            KeyCode::Enter if form.focus != Field::Password => Some(form.focus.step(true)),
            KeyCode::Enter if form.session.is_none() => Some(Field::Session),
            KeyCode::Enter if form.user.is_empty() => Some(Field::User),
            _ => None,
        };
        if let Some(target) = next {
            if let Some(draft) = form.user_edit.take() {
                let old_user = form.user.clone();
                form.change_user(draft.trim().into(), &mut send)?;
                if form.user != old_user && !form.session_picked {
                    form.session = preferred(&form.user);
                }
            }
            form.focus = target;
            continue;
        }

        match (form.focus, key.code) {
            (Field::Session, KeyCode::Left | KeyCode::Right) => {
                form.session = cycle(form.session, sessions.len(), key.code == KeyCode::Right);
                form.session_picked = true;
            }
            (Field::User, KeyCode::Left | KeyCode::Right) => {
                form.user_edit = None;
                let index = accounts.iter().position(|user| user == &form.user);
                if let Some(index) = cycle(index, accounts.len(), key.code == KeyCode::Right) {
                    form.change_user(accounts[index].clone(), &mut send)?;
                    if !form.session_picked {
                        form.session = preferred(&form.user);
                    }
                }
            }
            (Field::User, KeyCode::Backspace) => {
                form.user_edit
                    .get_or_insert_with(|| form.user.clone())
                    .pop();
            }
            (Field::User, KeyCode::Char(ch)) if !control && !ch.is_control() => {
                let draft = form.user_edit.get_or_insert_with(String::new);
                if draft.len() < 4096 {
                    draft.push(ch);
                }
            }
            (Field::Password, KeyCode::Enter) if form.retry => {
                form.retry = false;
                form.notice.clear();
            }
            (Field::Password, KeyCode::Enter) => {
                if let Some(prompt) = form.prompt.take() {
                    let text = std::mem::take(&mut form.answer);
                    let answer = matches!(prompt, Prompt::Text { .. }).then_some(text);
                    reply = Some(send(
                        json!({"type":"post_auth_message_response","response":answer}),
                    )?);
                }
            }
            (Field::Password, KeyCode::Backspace) => {
                form.answer.pop();
            }
            (Field::Password, KeyCode::Char(ch))
                if !control
                    && !ch.is_control()
                    && form.answer.len() < 4096
                    && matches!(form.prompt, Some(Prompt::Text { .. })) =>
            {
                form.answer.push(ch)
            }
            _ => {}
        }
    }
}

fn preview_reply(message: Value) -> Result<Value> {
    Ok(match message["type"].as_str() {
        Some("create_session") => json!({
            "type":"auth_message","auth_message_type":"secret","auth_message":"Password:"
        }),
        Some("post_auth_message_response") if message["response"] != "demo" => json!({
            "type":"error","error_type":"auth_error","description":"Demo password is demo."
        }),
        Some("post_auth_message_response" | "start_session" | "cancel_session") => {
            json!({"type":"success"})
        }
        _ => return Err("unknown preview request".into()),
    })
}

fn run(preview: bool) -> Result<()> {
    let settings = Settings::load(preview)?;
    let mut socket = if preview {
        None
    } else {
        Some(UnixStream::connect(
            env::var_os("GREETD_SOCK").ok_or("GREETD_SOCK is not set")?,
        )?)
    };
    let sessions = if preview {
        [("hyprland", "Hyprland"), ("sway", "Sway")]
            .into_iter()
            .map(|(id, name)| Session {
                id: id.into(),
                name: name.into(),
                argv: vec![id.into()],
                desktop: name.into(),
            })
            .collect()
    } else {
        read_sessions()
    };
    if sessions.is_empty() {
        return Err("no Wayland sessions found".into());
    }
    let state = settings
        .state
        .as_ref()
        .and_then(|path| fs::read(path).ok())
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default();
    let stopping = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, stopping.clone())?;
    }
    terminal::enable_raw_mode()?;
    let mut screen = Screen {
        settings: &settings,
        stopping,
        clock: String::new(),
        clock_updated: None,
    };
    execute!(io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)?;
    login(
        &mut screen,
        |message| match &mut socket {
            Some(socket) => request(socket, message),
            None => preview_reply(message),
        },
        &sessions,
        state,
    )
}

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let preview = match args.as_slice() {
        [] => false,
        [arg] if arg == "--preview" => true,
        _ => {
            eprintln!("Usage: greeter-rust [--preview]");
            std::process::exit(2);
        }
    };
    if let Err(error) = run(preview) {
        eprintln!("greeter: {error}");
        std::process::exit(1);
    }
    if preview {
        println!("Preview: demo login accepted. No session started.");
    }
}

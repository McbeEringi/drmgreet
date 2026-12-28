use crossterm::{cursor, event, execute, terminal};
use event::{Event, KeyCode, KeyEventKind, KeyModifiers};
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

enum Input {
    Text(String),
    Back,
    Sessions,
}

struct Screen<'a> {
    settings: &'a Settings,
    stopping: Arc<AtomicBool>,
}

impl Drop for Screen<'_> {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            terminal::Clear(terminal::ClearType::All),
            cursor::MoveTo(0, 0),
            terminal::LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

impl Screen<'_> {
    fn input(&self, lines: &[String], prompt: &str, secret: bool) -> Result<Input> {
        let mut value = String::new();
        let mut clock = String::new();
        let mut updated = None;
        let mut redraw = true;
        loop {
            if self.stopping.load(Ordering::Relaxed) {
                return Err("interrupted".into());
            }
            if updated.is_none_or(|time: Instant| time.elapsed() >= Duration::from_secs(1)) {
                let next = Command::new("date")
                    .arg(format!("+{}", self.settings.time_format))
                    .output()
                    .ok()
                    .filter(|out| out.status.success())
                    .map(|out| safe(&String::from_utf8_lossy(&out.stdout)))
                    .unwrap_or_default();
                redraw |= next != clock;
                clock = next;
                updated = Some(Instant::now());
            }
            if redraw {
                let (_, height) = terminal::size()?;
                let mut out = io::stdout().lock();
                execute!(
                    out,
                    cursor::MoveTo(0, 0),
                    terminal::Clear(terminal::ClearType::All)
                )?;
                write!(out, " {}  {}\r\n\r\n", safe(&self.settings.greeting), clock)?;
                if self.settings.state.is_none() {
                    write!(out, " Preview: demo password is demo\r\n")?;
                }
                let start = lines.len().saturating_sub(usize::from(
                    height.saturating_sub(if self.settings.state.is_none() { 5 } else { 4 }),
                ));
                for line in &lines[start..] {
                    write!(out, " {}\r\n", safe(line))?;
                }
                let shown = if secret {
                    "*".repeat(value.chars().count())
                } else {
                    safe(&value)
                };
                write!(out, " {} {}", safe(prompt), shown)?;
                out.flush()?;
                redraw = false;
            }
            if !event::poll(Duration::from_millis(250))? {
                continue;
            }
            let key = match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => key,
                Event::Resize(..) => {
                    redraw = true;
                    continue;
                }
                _ => continue,
            };
            match (key.code, key.modifiers.contains(KeyModifiers::CONTROL)) {
                (KeyCode::Char('c'), true) => return Err("interrupted".into()),
                (KeyCode::Char('s'), true) => return Ok(Input::Sessions),
                (KeyCode::Esc, _) => return Ok(Input::Back),
                (KeyCode::Enter, _) => return Ok(Input::Text(value)),
                (KeyCode::Backspace, _) => {
                    value.pop();
                }
                (KeyCode::Char(c), false) if value.len() < 4096 => value.push(c),
                _ => continue,
            }
            redraw = true;
        }
    }
}

fn menu(
    screen: &Screen,
    labels: &[String],
    title: &str,
    manual: bool,
    notice: &str,
) -> Result<Option<String>> {
    let mut page = 0;
    let mut message = notice.to_owned();
    let count = labels.len().div_ceil(5).max(1);
    loop {
        let mut lines = vec![message.clone(), format!("{title} ({}/{count})", page + 1)];
        lines.extend(
            labels
                .iter()
                .enumerate()
                .skip(page * 5)
                .take(5)
                .map(|(i, label)| format!("{}  {label}", i + 1)),
        );
        let prompt = if manual {
            "Number or username ([ / ] page):"
        } else {
            "Number ([ / ] page, Esc back):"
        };
        match screen.input(&lines, prompt, false)? {
            Input::Text(text) => match text.trim() {
                "[" => page = page.saturating_sub(1),
                "]" => page = (page + 1).min(count - 1),
                entry => {
                    if let Ok(index) = entry.parse::<usize>() {
                        if (1..=labels.len()).contains(&index) {
                            return Ok(Some(if manual {
                                labels[index - 1].clone()
                            } else {
                                entry.into()
                            }));
                        }
                    }
                    if manual && !entry.is_empty() {
                        return Ok(Some(entry.strip_prefix('@').unwrap_or(entry).into()));
                    }
                    message = "Choose a number from the list.".into();
                }
            },
            Input::Back if !manual => return Ok(None),
            _ => {}
        }
    }
}

fn choose_session(screen: &Screen, sessions: &[Session]) -> Result<Option<usize>> {
    let labels: Vec<_> = sessions.iter().map(|s| s.name.clone()).collect();
    Ok(menu(screen, &labels, "Wayland session", false, "")?
        .and_then(|n| n.parse::<usize>().ok())
        .map(|n| n - 1))
}

fn login(
    screen: &Screen,
    mut send: impl FnMut(Value) -> Result<Value>,
    sessions: &[Session],
    mut state: State,
) -> Result<()> {
    let mut user = std::mem::take(&mut state.last_user);
    let mut notice = String::new();
    loop {
        if user.is_empty() {
            let accounts = if screen.settings.state.is_none() {
                vec!["demo".into(), "guest".into()]
            } else {
                users()
            };
            user = menu(screen, &accounts, "User", true, &notice)?.unwrap_or_default();
            if user.is_empty() {
                continue;
            }
        }
        let mut selected = state
            .sessions
            .get(&user)
            .and_then(|id| sessions.iter().position(|s| &s.id == id))
            .or_else(|| {
                sessions
                    .iter()
                    .position(|s| s.id.eq_ignore_ascii_case(&screen.settings.default_session))
            });
        if selected.is_none() {
            selected = choose_session(screen, sessions)?;
            if selected.is_none() {
                user.clear();
                continue;
            }
        }
        let mut response = send(json!({"type":"create_session","username":user}))?;
        loop {
            let session = &sessions[selected.ok_or("missing session")?];
            let current = format!("{user} / {}   (Esc: user, Ctrl-S: session)", session.name);
            match response["type"].as_str() {
                Some("success") => {
                    let mut env = vec![
                        "XDG_SESSION_TYPE=wayland".into(),
                        format!("XDG_SESSION_DESKTOP={}", session.id),
                    ];
                    if !session.desktop.is_empty() {
                        env.push(format!("XDG_CURRENT_DESKTOP={}", session.desktop));
                    }
                    let reply = send(json!({"type":"start_session","cmd":session.argv,"env":env}))?;
                    if reply["type"] == "success" {
                        state.last_user = user;
                        state
                            .sessions
                            .insert(state.last_user.clone(), session.id.clone());
                        if let Some(path) = &screen.settings.state {
                            if let Err(error) = state.save(path) {
                                eprintln!("could not remember session: {error}");
                            }
                        }
                        return Ok(());
                    }
                    response = reply;
                    if response["type"] != "error" {
                        return Err("unexpected start_session response".into());
                    }
                }
                Some("error") => {
                    notice = response["description"]
                        .as_str()
                        .unwrap_or("Login failed.")
                        .into();
                    send(json!({"type":"cancel_session"}))?;
                    match screen.input(
                        &[current, notice.clone()],
                        "Enter to retry or Esc to choose user:",
                        false,
                    )? {
                        Input::Back => {
                            user.clear();
                            break;
                        }
                        Input::Sessions => {
                            if let Some(index) = choose_session(screen, sessions)? {
                                selected = Some(index);
                            }
                        }
                        Input::Text(_) => {}
                    }
                    notice.clear();
                    response = send(json!({"type":"create_session","username":user}))?;
                }
                Some("auth_message") => {
                    let kind = response["auth_message_type"]
                        .as_str()
                        .ok_or("missing PAM message type")?;
                    let message = response["auth_message"].as_str().unwrap_or("");
                    let informational = matches!(kind, "info" | "error");
                    if !informational && !matches!(kind, "visible" | "secret") {
                        return Err("unknown PAM message type".into());
                    }
                    let mut lines = vec![current, notice.clone()];
                    if informational {
                        lines.extend(message.lines().map(str::to_owned));
                    }
                    let prompt = if informational {
                        "Enter to continue"
                    } else if let Some((leading, prompt)) =
                        message.trim_end_matches('\n').rsplit_once('\n')
                    {
                        lines.extend(leading.lines().map(str::to_owned));
                        prompt
                    } else {
                        message
                    };
                    let answer = match screen.input(&lines, prompt, kind == "secret") {
                        Ok(answer) => answer,
                        Err(error) => {
                            let _ = send(json!({"type":"cancel_session"}));
                            return Err(error);
                        }
                    };
                    match answer {
                        Input::Text(text) => {
                            let answer = (!informational).then_some(text);
                            response = send(
                                json!({"type":"post_auth_message_response","response":answer}),
                            )?;
                            notice.clear();
                        }
                        Input::Back => {
                            send(json!({"type":"cancel_session"}))?;
                            user.clear();
                            notice.clear();
                            break;
                        }
                        Input::Sessions => {
                            if let Some(index) = choose_session(screen, sessions)? {
                                selected = Some(index);
                            }
                        }
                    }
                }
                _ => return Err("unexpected greetd response".into()),
            }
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
    let screen = Screen {
        settings: &settings,
        stopping,
    };
    execute!(io::stdout(), terminal::EnterAlternateScreen)?;
    login(
        &screen,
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

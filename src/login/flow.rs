use super::{
    form::{prompt_parts, Field, Form, Prompt},
    ipc::Connection,
    sessions::{self, Session},
    state::State,
};
use crate::Result;
use crate::{config::Settings, input::keybinds::Action, ui::log as ui_log};
use crossterm::event::KeyEvent;
use serde_json::{json, Value};
use std::{
    ffi::CStr,
    process::Command,
    sync::{
        mpsc::{self, Receiver, TryRecvError},
        Mutex,
    },
    thread,
};

fn users() -> Vec<String> {
    static PASSWD_ENUMERATION: Mutex<()> = Mutex::new(());
    let mut users = Vec::new();
    {
        let _guard = PASSWD_ENUMERATION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: This is the program's only passwd enumeration. The lock
        // serializes access to libc's cursor and the static entry it returns.
        // Copy each name before advancing the cursor or closing the database.
        unsafe {
            libc::setpwent();
            while let Some(entry) = libc::getpwent().as_ref() {
                if (1000..=60000).contains(&entry.pw_uid) && !entry.pw_name.is_null() {
                    users.push(CStr::from_ptr(entry.pw_name).to_string_lossy().into_owned());
                }
            }
            libc::endpwent();
        }
    }
    users.sort();
    users.dedup();
    users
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

enum Submission {
    Start { user: String, answer: String },
    Respond(Option<String>),
}

impl Submission {
    fn new(form: &Form) -> Self {
        match &form.prompt {
            Some(Prompt::Text { .. }) => Self::Respond(Some(form.answer.clone())),
            Some(Prompt::Notice) => Self::Respond(None),
            None => Self::Start {
                user: form.user.clone(),
                answer: form.answer.clone(),
            },
        }
    }

    fn send(
        self,
        mut send: impl FnMut(Value) -> Result<Value>,
        mut notify: impl FnMut(String),
    ) -> Result<VerificationReply> {
        let answer = match self {
            Self::Respond(answer) => answer,
            Self::Start { user, answer } => {
                let reply = send(json!({"type":"create_session","username":user}))?;
                if reply["type"] != "auth_message" || reply["auth_message_type"] != "secret" {
                    return Ok(VerificationReply {
                        reply,
                        sent_answer: false,
                    });
                }
                let (notice, _) = prompt_parts(reply["auth_message"].as_str().unwrap_or(""));
                if !notice.is_empty() {
                    notify(notice.to_owned());
                }
                Some(answer)
            }
        };
        let sent_answer = answer.is_some();
        let reply = send(json!({"type":"post_auth_message_response","response":answer}))?;
        Ok(VerificationReply { reply, sent_answer })
    }
}

struct VerificationReply {
    reply: Value,
    sent_answer: bool,
}

enum VerificationEvent {
    Notice(String),
    Complete(VerificationReply),
}

type BackgroundReply = std::result::Result<VerificationEvent, String>;

trait LoginTransport {
    fn send(&mut self, message: Value) -> Result<Value>;
    fn verify(&mut self, submission: Submission) -> Result<()>;
    fn poll_verification(&mut self) -> Result<Option<VerificationEvent>>;
}

struct BackgroundTransport {
    connection: Connection,
    pending: Option<Receiver<BackgroundReply>>,
}

impl LoginTransport for BackgroundTransport {
    fn send(&mut self, message: Value) -> Result<Value> {
        assert!(self.pending.is_none(), "greetd requests must be serialized");
        self.connection.send(message)
    }

    fn verify(&mut self, submission: Submission) -> Result<()> {
        assert!(
            self.pending.is_none(),
            "only one verification can be pending"
        );
        let mut connection = self.connection.try_clone()?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("greetd-verification".into())
            .spawn(move || {
                let reply = submission.send(
                    |message| connection.send(message),
                    |notice| {
                        let _ = tx.send(Ok(VerificationEvent::Notice(notice)));
                    },
                );
                let _ = tx.send(
                    reply
                        .map(VerificationEvent::Complete)
                        .map_err(|error| error.to_string()),
                );
            })?;
        self.pending = Some(rx);
        Ok(())
    }

    fn poll_verification(&mut self) -> Result<Option<VerificationEvent>> {
        let Some(rx) = &self.pending else {
            return Ok(None);
        };
        match rx.try_recv() {
            Ok(Ok(event @ VerificationEvent::Notice(_))) => Ok(Some(event)),
            Ok(reply) => {
                self.pending = None;
                Ok(Some(reply?))
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("verification worker disconnected".into()),
        }
    }
}

fn request_power_change(command: &str) -> Result<()> {
    let output = Command::new("systemctl")
        .args(["--no-ask-password", command])
        .output()?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        let error = error.trim();
        if error.is_empty() {
            return Err(format!("systemctl exited with {}", output.status).into());
        }
        return Err(error.into());
    }
    Ok(())
}

pub(crate) struct LoginData {
    sessions: Vec<Session>,
    state: State,
    accounts: Vec<String>,
}

impl LoginData {
    pub(crate) fn load(preview: bool, settings: &Settings) -> Self {
        Self {
            sessions: sessions::load(preview, settings.session_dirs.as_deref()),
            state: if preview {
                State::default()
            } else {
                State::load()
            },
            accounts: load_accounts(preview),
        }
    }
}

fn load_accounts(preview: bool) -> Vec<String> {
    if preview {
        vec!["demo".into(), "guest".into()]
    } else {
        users()
    }
}

pub(crate) fn login(
    connection: Connection,
    data: LoginData,
    preview: bool,
    settings: &Settings,
    mut read_key: impl FnMut(&mut Form, &[Session], bool) -> Result<Option<KeyEvent>>,
) -> Result<()> {
    let transport = BackgroundTransport {
        connection,
        pending: None,
    };
    login_with_accounts(
        data.state,
        transport,
        &data.sessions,
        &data.accounts,
        preview,
        settings,
        |form, redraw| read_key(form, &data.sessions, redraw),
    )
}

fn login_with_accounts(
    mut state: State,
    mut transport: impl LoginTransport,
    sessions: &[Session],
    accounts: &[String],
    preview: bool,
    settings: &Settings,
    mut read_key: impl FnMut(&mut Form, bool) -> Result<Option<KeyEvent>>,
) -> Result<()> {
    let preferred = |user: &str| {
        if user.is_empty() {
            return None;
        }
        state
            .sessions
            .get(user)
            .and_then(|id| sessions.iter().position(|session| &session.id == id))
    };
    let session = preferred(&state.last_user);
    let mut form = Form {
        focus: if session.is_some() {
            Field::Password
        } else {
            Field::Session
        },
        session,
        session_command: None,
        session_edit: None,
        session_picked: false,
        session_slide: Default::default(),
        user: state.last_user.clone(),
        user_edit: None,
        user_typed: false,
        user_slide: Default::default(),
        answer: String::new(),
        masked_answer: String::new(),
        prompt: None,
        notice: String::new(),
        new_notice_batch: false,
        verifying: false,
    };
    let mut redraw_ui = true;
    let mut answer_edited = false;
    loop {
        let response = match transport.poll_verification()? {
            Some(VerificationEvent::Notice(notice)) => {
                form.add_notice(&notice);
                redraw_ui = true;
                None
            }
            Some(VerificationEvent::Complete(response)) => Some(response),
            None => None,
        };
        if let Some(VerificationReply {
            mut reply,
            sent_answer,
        }) = response
        {
            form.verifying = false;
            form.prompt = None;
            redraw_ui = true;
            if reply["type"] == "success" {
                let session = form.session.map(|index| &sessions[index]);
                let mut env = vec!["XDG_SESSION_TYPE=wayland".into()];
                if let Some(session) = session {
                    env.push(format!("XDG_SESSION_DESKTOP={}", session.id));
                    if !session.desktop.is_empty() {
                        env.push(format!("XDG_CURRENT_DESKTOP={}", session.desktop));
                    }
                }
                let args = form
                    .session_command
                    .as_deref()
                    .or_else(|| session.map(|session| session.argv.as_slice()))
                    .ok_or("missing session")?;
                // greetd joins cmd into a shell command. Escape each argument
                // separately and keep a leading hyphen away from exec's options.
                let mut cmd: Vec<_> = args.iter().map(|arg| sessions::quote_arg(arg)).collect();
                if args[0].starts_with('-') {
                    cmd[0] = sessions::quote_arg(&format!("./{}", args[0]));
                }
                reply = transport.send(json!({"type":"start_session","cmd":cmd,"env":env}))?;
                if reply["type"] == "success" {
                    if !preview {
                        state.last_user = form.user;
                        if let Some(session) = session {
                            state
                                .sessions
                                .insert(state.last_user.clone(), session.id.clone());
                        }
                        if let Err(error) = state.save() {
                            ui_log::report(format!("could not remember session: {error}"));
                        }
                    }
                    return Ok(());
                }
                if reply["type"] != "error" {
                    return Err("unexpected start_session response".into());
                }
                transport.send(json!({"type":"cancel_session"}))?;
                form.new_notice_batch = true;
                form.add_notice(
                    reply["description"]
                        .as_str()
                        .unwrap_or("Could not start session."),
                );
            } else {
                match reply["type"].as_str() {
                    Some("auth_message") => {
                        if sent_answer && !answer_edited {
                            form.clear_answer();
                        }
                        form.show_prompt(&reply)?;
                    }
                    Some("error") => {
                        transport.send(json!({"type":"cancel_session"}))?;
                        form.add_notice(reply["description"].as_str().unwrap_or("Login failed."));
                    }
                    _ => return Err("unexpected greetd response".into()),
                }
            }
        }

        let key = match read_key(&mut form, redraw_ui) {
            Ok(Some(key)) => key,
            Ok(None) => {
                redraw_ui = false;
                continue;
            }
            Err(error) => {
                if !form.verifying {
                    let _ = form.cancel(&mut |message| transport.send(message));
                }
                return Err(error);
            }
        };
        let Some(action) = settings.keybinds.action(key) else {
            redraw_ui = false;
            continue;
        };
        redraw_ui = true;
        let next = match action {
            Action::Quit => {
                if !form.verifying {
                    form.cancel(&mut |message| transport.send(message))?;
                }
                return Err("interrupted".into());
            }
            Action::Shutdown | Action::Reboot => {
                let (command, label) = if action == Action::Shutdown {
                    ("poweroff", "Shutdown")
                } else {
                    ("reboot", "Reboot")
                };
                form.new_notice_batch = true;
                if preview {
                    form.add_notice(&format!("Preview: {label} requested."));
                } else if let Err(error) = request_power_change(command) {
                    form.add_notice(&format!("{label} failed: {error}"));
                } else {
                    form.add_notice(&format!("{label} requested."));
                }
                continue;
            }
            Action::FocusSession => Some(Field::Session),
            Action::FocusUser => Some(Field::User),
            Action::FocusPassword => Some(Field::Password),
            Action::Cancel => {
                form.notice.clear();
                if form.focus == Field::Password {
                    answer_edited |= !form.answer.is_empty();
                    form.clear_answer();
                }
                form.session_edit = None;
                form.user_edit = None;
                continue;
            }
            Action::FocusPrev => Some(form.focus.step(false)),
            Action::FocusNext => Some(form.focus.step(true)),
            Action::Confirm if form.focus != Field::Password => Some(form.focus.step(true)),
            Action::Confirm if !form.has_session() => Some(Field::Session),
            Action::Confirm if form.user.is_empty() => Some(Field::User),
            _ => None,
        };
        if let Some(target) = next {
            redraw_ui = form.user_edit.is_some() || form.session_edit.is_some();
            if !form.commit_session_edit() {
                continue;
            }
            if let Some(draft) = form.user_edit.take() {
                let old_user = form.user.clone();
                form.change_user(draft.trim().into(), &mut |message| transport.send(message))?;
                form.user_typed = true;
                if form.user != old_user && !form.session_picked {
                    form.select_session(preferred(&form.user), false);
                }
            }
            form.focus = target;
            continue;
        }

        if form.verifying && form.focus != Field::Password {
            redraw_ui = false;
            continue;
        }

        match (form.focus, action) {
            (Field::Session, Action::ChoicePrev | Action::ChoiceNext) => {
                let left = action == Action::ChoicePrev;
                if let Some(index) = cycle(form.session, sessions.len(), !left) {
                    if form.session_edit.take().is_some()
                        && form.session == Some(index)
                        && form.session_command.is_none()
                    {
                        form.session_slide.advance(left);
                    }
                    form.select_session(Some(index), left);
                    form.session_picked = true;
                }
            }
            (Field::Session, Action::Backspace) => {
                if let Some(draft) = &mut form.session_edit {
                    draft.pop();
                } else if let Some(args) = &form.session_command {
                    let mut draft = sessions::display_command(args);
                    draft.pop();
                    form.session_edit = Some(draft);
                } else if let Some(index) = form.session {
                    form.session_edit = Some(sessions::display_command(&sessions[index].argv));
                }
            }
            (Field::Session, Action::Insert(ch)) => {
                let draft = form.session_edit.get_or_insert_with(|| {
                    form.session_command
                        .as_deref()
                        .map_or_else(String::new, sessions::display_command)
                });
                if draft.len() + ch.len_utf8() <= 4096 {
                    draft.push(ch);
                }
            }
            (Field::User, Action::ChoicePrev | Action::ChoiceNext) => {
                let left = action == Action::ChoicePrev;
                let was_editing = form.user_edit.take().is_some();
                let index = accounts.iter().position(|user| user == &form.user);
                if let Some(index) = cycle(index, accounts.len(), !left) {
                    if was_editing || form.user_typed || form.user != accounts[index] {
                        form.user_slide.advance(left);
                    }
                    form.change_user(accounts[index].clone(), &mut |message| {
                        transport.send(message)
                    })?;
                    form.user_typed = false;
                    if !form.session_picked {
                        form.select_session(preferred(&form.user), left);
                    }
                }
            }
            (Field::User, Action::Backspace) => {
                form.user_edit
                    .get_or_insert_with(|| form.user.clone())
                    .pop();
            }
            (Field::User, Action::Insert(ch)) => {
                let draft = form.user_edit.get_or_insert_with(String::new);
                if draft.len() < 4096 {
                    draft.push(ch);
                }
            }
            (Field::Password, Action::Confirm) if !form.verifying => {
                form.new_notice_batch |= form.prompt.is_none();
                transport.verify(Submission::new(&form))?;
                form.verifying = true;
                answer_edited = false;
            }
            (Field::Password, Action::Backspace) => {
                answer_edited |= form.pop_answer();
            }
            (Field::Password, Action::Insert(ch))
                if form.answer.len() < 4096 && !matches!(form.prompt, Some(Prompt::Notice)) =>
            {
                form.push_answer(ch, &settings.password_mask);
                answer_edited = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    fn login_with_keys(
        state: State,
        transport: impl LoginTransport,
        sessions: &[Session],
        preview: bool,
        settings: &Settings,
        read_key: impl FnMut(&mut Form, bool) -> Result<Option<KeyEvent>>,
    ) -> Result<()> {
        login_with_accounts(
            state,
            transport,
            sessions,
            &load_accounts(preview),
            preview,
            settings,
            read_key,
        )
    }

    use super::super::ipc::Connection;
    use super::*;
    use crossterm::event::{KeyCode, KeyModifiers};
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
    };

    struct TestTransport<F> {
        send: F,
        pending: VecDeque<VerificationEvent>,
        delay: usize,
        polls_left: usize,
    }

    impl<F> TestTransport<F> {
        fn new(send: F) -> Self {
            Self {
                send,
                pending: VecDeque::new(),
                delay: 0,
                polls_left: 0,
            }
        }
    }

    impl<F: FnMut(Value) -> Result<Value>> LoginTransport for TestTransport<F> {
        fn send(&mut self, message: Value) -> Result<Value> {
            assert!(self.pending.is_empty());
            (self.send)(message)
        }

        fn verify(&mut self, submission: Submission) -> Result<()> {
            assert!(self.pending.is_empty());
            let reply = submission.send(&mut self.send, |notice| {
                self.pending.push_back(VerificationEvent::Notice(notice));
            })?;
            self.pending.push_back(VerificationEvent::Complete(reply));
            self.polls_left = self.delay;
            Ok(())
        }

        fn poll_verification(&mut self) -> Result<Option<VerificationEvent>> {
            if self.polls_left != 0
                && matches!(self.pending.front(), Some(VerificationEvent::Complete(_)))
            {
                self.polls_left -= 1;
                Ok(None)
            } else {
                Ok(self.pending.pop_front())
            }
        }
    }

    fn demo_history() -> State {
        State {
            sessions: [("demo".into(), "hyprland".into())].into(),
            ..State::default()
        }
    }

    #[test]
    fn power_shortcuts_show_notices_in_preview() {
        use crossterm::event::KeyEventKind;

        let settings = Settings::default();
        let mut steps = [
            ("", KeyCode::F(1), KeyEventKind::Repeat),
            ("", KeyCode::F(1), KeyEventKind::Press),
            (
                "Preview: Shutdown requested.",
                KeyCode::F(2),
                KeyEventKind::Press,
            ),
            (
                "Preview: Reboot requested.",
                KeyCode::Char('c'),
                KeyEventKind::Press,
            ),
        ]
        .into_iter();
        let result = login_with_keys(
            State::default(),
            TestTransport::new(|_| panic!("power actions must not send greetd requests")),
            &[],
            true,
            &settings,
            |form, _| {
                let (notice, key, kind) = steps.next().expect("unexpected extra key");
                assert_eq!(form.notice, notice);
                let modifiers = if key == KeyCode::Char('c') {
                    KeyModifiers::CONTROL
                } else {
                    KeyModifiers::NONE
                };
                Ok(Some(KeyEvent::new_with_kind(key, modifiers, kind)))
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "interrupted");
        assert!(steps.next().is_none());
    }

    #[test]
    fn initial_session_is_blank_without_a_matching_history_entry() {
        let sessions = sessions::load(true, None);
        for (user, remembered, expected) in [
            ("", None, None),
            ("demo", None, None),
            ("demo", Some("removed"), None),
            (
                "demo",
                Some("sway"),
                sessions.iter().position(|session| session.id == "sway"),
            ),
        ] {
            let mut state = State {
                last_user: user.into(),
                ..State::default()
            };
            if let Some(remembered) = remembered {
                state.sessions.insert(user.into(), remembered.into());
            }
            let result = login_with_keys(
                state,
                TestTransport::new(|_| panic!("should not send a request")),
                &sessions,
                true,
                &Settings::default(),
                |form, _| {
                    assert_eq!(form.session, expected);
                    assert!(
                        form.focus
                            == if expected.is_some() {
                                Field::Password
                            } else {
                                Field::Session
                            }
                    );
                    Err("test finished".into())
                },
            );
            assert_eq!(result.unwrap_err().to_string(), "test finished");
        }
    }

    #[test]
    fn expands_and_starts_a_desktop_session_with_all_arguments() -> Result<()> {
        let mut sessions = sessions::load(true, None);
        sessions[0].argv = ["uwsm", "start", "--", "hyprland.desktop", "a'b", ""]
            .map(str::to_owned)
            .into();
        let mut keys = [
            KeyCode::Right,
            KeyCode::Backspace,
            KeyCode::Char('x'),
            KeyCode::Esc,
            KeyCode::Backspace,
            KeyCode::Enter,
            KeyCode::Enter,
            KeyCode::Enter,
        ]
        .into_iter()
        .chain("demo".chars().map(KeyCode::Char))
        .chain([KeyCode::Enter]);
        let mut preview = Connection::Preview(std::time::Duration::ZERO);
        let mut started = false;
        login_with_keys(
            State {
                last_user: "demo".into(),
                ..State::default()
            },
            TestTransport::new(|message: Value| {
                if message["type"] == "start_session" {
                    assert_eq!(
                        message["cmd"],
                        json!(["uwsm", "start", "--", "hyprland.desktop", "'a'\\''b'", "''"])
                    );
                    assert_eq!(message["env"], json!(["XDG_SESSION_TYPE=wayland"]));
                    started = true;
                }
                preview.send(message)
            }),
            &sessions,
            true,
            &Settings::default(),
            |form, _| {
                let key = keys.next().expect("expected to start the session");
                if key == KeyCode::Backspace {
                    assert_eq!(form.session, Some(0));
                    assert!(form.session_edit.is_none());
                    assert!(form.session_command.is_none());
                }
                if key == KeyCode::Enter && form.focus == Field::Session {
                    assert_eq!(
                        form.session_edit.as_deref(),
                        Some("uwsm start -- hyprland.desktop 'a'\\''b' ''")
                    );
                }
                Ok(Some(KeyEvent::new(key, KeyModifiers::NONE)))
            },
        )?;
        assert!(started);
        Ok(())
    }

    #[test]
    fn starts_a_quoted_session_command_after_authentication_without_desktop_entries() -> Result<()>
    {
        let path = "'/home/demo/my session' -- '$HOME'";
        let mut keys = path
            .chars()
            .map(KeyCode::Char)
            .chain([KeyCode::Enter, KeyCode::Right, KeyCode::Enter])
            .chain("demo".chars().map(KeyCode::Char))
            .chain([KeyCode::Enter]);
        let requests = RefCell::new(Vec::new());
        let mut preview = Connection::Preview(std::time::Duration::ZERO);
        login_with_keys(
            State::default(),
            TestTransport::new(|message: Value| {
                requests.borrow_mut().push(message.clone());
                preview.send(message)
            }),
            &[],
            true,
            &Settings::default(),
            |_, _| {
                assert!(requests.borrow().is_empty());
                Ok(Some(KeyEvent::new(
                    keys.next().expect("still entering login"),
                    KeyModifiers::NONE,
                )))
            },
        )?;
        let requests = requests.into_inner();
        assert_eq!(requests[0]["type"], "create_session");
        assert_eq!(requests[1]["type"], "post_auth_message_response");
        assert_eq!(requests[2]["type"], "start_session");
        assert_eq!(
            requests[2]["cmd"],
            json!(["'/home/demo/my session'", "--", "'$HOME'"])
        );
        Ok(())
    }

    #[test]
    fn moving_focus_and_typing_do_not_start_authentication() -> Result<()> {
        let mut keys = [
            KeyCode::Enter,
            KeyCode::Right,
            KeyCode::Down,
            KeyCode::Up,
            KeyCode::Enter,
            KeyCode::Tab,
            KeyCode::Up,
            KeyCode::Char('d'),
            KeyCode::Char('e'),
            KeyCode::Char('m'),
            KeyCode::Char('o'),
            KeyCode::Enter,
        ]
        .into_iter();
        let requests = RefCell::new(Vec::new());
        let mut preview = Connection::Preview(std::time::Duration::ZERO);
        login_with_keys(
            demo_history(),
            TestTransport::new(|message: Value| {
                requests
                    .borrow_mut()
                    .push(message["type"].as_str().unwrap().to_owned());
                preview.send(message)
            }),
            &sessions::load(true, None),
            true,
            &Settings::default(),
            |_, _| {
                assert!(requests.borrow().is_empty());
                Ok(Some(KeyEvent::new(
                    keys.next().expect("demo login should finish"),
                    KeyModifiers::NONE,
                )))
            },
        )?;
        assert_eq!(
            requests.into_inner(),
            [
                "create_session",
                "post_auth_message_response",
                "start_session"
            ]
        );
        Ok(())
    }

    #[test]
    fn additional_pam_prompts_wait_for_another_enter() -> Result<()> {
        let mut keys = [
            KeyCode::Enter,
            KeyCode::Right,
            KeyCode::Down,
            KeyCode::Char('x'),
            KeyCode::Enter,
            KeyCode::Char('y'),
            KeyCode::Enter,
        ]
        .into_iter();
        let requests = Cell::new(0);
        login_with_keys(
            demo_history(),
            TestTransport::new(|message: Value| {
                let count = requests.get();
                requests.set(count + 1);
                Ok(match count {
                    0 => {
                        assert_eq!(message["type"], "create_session");
                        json!({"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"})
                    }
                    1 => {
                        assert_eq!(message["response"], "x");
                        json!({"type":"auth_message","auth_message_type":"secret","auth_message":"Second factor:"})
                    }
                    2 => {
                        assert_eq!(message["response"], "y");
                        json!({"type":"success"})
                    }
                    3 => {
                        assert_eq!(message["type"], "start_session");
                        json!({"type":"success"})
                    }
                    _ => panic!("unexpected request"),
                })
            }),
            &sessions::load(true, None),
            true,
            &Settings::default(),
            |form, _| {
                let code = keys.next().expect("login should finish");
                if requests.get() > 0 {
                    assert_eq!(requests.get(), 2);
                    assert!(matches!(form.prompt, Some(Prompt::Text { .. })));
                }
                Ok(Some(KeyEvent::new(code, KeyModifiers::NONE)))
            },
        )?;
        assert_eq!(requests.get(), 4);
        Ok(())
    }
    #[test]
    fn socket_verification_returns_control_while_the_reply_is_pending() -> Result<()> {
        use std::{
            io::{Read, Write},
            os::unix::net::UnixStream,
            time::{Duration, Instant},
        };

        let (client, mut server) = UnixStream::pair()?;
        server.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut transport = BackgroundTransport {
            connection: Connection::Greetd(client),
            pending: None,
        };
        transport.verify(Submission::Respond(Some("demo".into())))?;
        let mut size = [0; 4];
        server.read_exact(&mut size)?;
        let mut request = vec![0; u32::from_ne_bytes(size) as usize];
        server.read_exact(&mut request)?;
        let request: Value = serde_json::from_slice(&request)?;
        assert_eq!(request["type"], "post_auth_message_response");
        assert!(transport.poll_verification()?.is_none());

        let response = br#"{"type":"error","error_type":"auth_error"}"#;
        server.write_all(&(response.len() as u32).to_ne_bytes())?;
        server.write_all(response)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(VerificationEvent::Complete(response)) = transport.poll_verification()? {
                assert_eq!(response.reply["type"], "error");
                assert!(response.sent_answer);
                return Ok(());
            }
            assert!(
                Instant::now() < deadline,
                "verification did not reach the UI"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn edits_made_during_verification_remain_after_failure() -> Result<()> {
        let mut sent = 0;
        let mut transport = TestTransport::new(|message: Value| {
            Ok(match message["type"].as_str().unwrap() {
                "create_session" => json!({
                    "type":"auth_message", "auth_message_type":"secret", "auth_message":"Password:"
                }),
                "post_auth_message_response" => {
                    sent += 1;
                    if sent == 1 {
                        assert_eq!(message["response"], "x");
                        json!({"type":"error","error_type":"auth_error","description":"incorrect"})
                    } else {
                        assert_eq!(sent, 2);
                        assert_eq!(message["response"], "xy");
                        json!({"type":"success"})
                    }
                }
                "cancel_session" | "start_session" => json!({"type":"success"}),
                _ => panic!("unexpected request"),
            })
        });
        transport.delay = 2;
        let mut step = 0;
        login_with_keys(
            demo_history(),
            transport,
            &sessions::load(true, None),
            true,
            &Settings::default(),
            |form, _| {
                if step == 0 {
                    step += 1;
                    return Ok(Some(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
                }
                let code = match step - 1 {
                    0 => KeyCode::Right,
                    1 => KeyCode::Down,
                    2 => KeyCode::Char('x'),
                    3 => KeyCode::Enter,
                    4 => {
                        assert!(form.verifying);
                        KeyCode::Enter
                    }
                    5 => {
                        assert!(form.verifying);
                        assert_eq!(form.answer, "x");
                        KeyCode::Char('y')
                    }
                    6 => {
                        assert!(!form.verifying);
                        assert_eq!(form.answer, "xy");
                        assert_eq!(form.notice, "incorrect");
                        KeyCode::Enter
                    }
                    _ => return Ok(None),
                };
                step += 1;
                Ok(Some(KeyEvent::new(code, KeyModifiers::NONE)))
            },
        )?;
        assert_eq!(sent, 2);
        assert_eq!(step, 8);
        Ok(())
    }
    #[test]
    fn escape_clears_password_and_notice_without_moving_focus() {
        for pending in [false, true] {
            let cancelled = Cell::new(false);
            let mut transport = TestTransport::new(|message: Value| {
                Ok(match message["type"].as_str().unwrap() {
                    "create_session" => json!({
                        "type":"auth_message", "auth_message_type":"secret", "auth_message":"PAM notice\nPassword:"
                    }),
                    "post_auth_message_response" => {
                        json!({"type":"error", "description":"incorrect"})
                    }
                    "cancel_session" => {
                        cancelled.set(true);
                        json!({"type":"success"})
                    }
                    _ => panic!("unexpected request"),
                })
            });
            if pending {
                transport.delay = 3;
            }
            let mut step = 0;
            let result = login_with_keys(
                demo_history(),
                transport,
                &sessions::load(true, None),
                true,
                &Settings::default(),
                |form, _| {
                    if step == 0 {
                        step += 1;
                        return Ok(Some(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
                    }
                    let code = match step - 1 {
                        0 => KeyCode::Right,
                        1 => KeyCode::Down,
                        2 => KeyCode::Char('x'),
                        3 if pending => KeyCode::Enter,
                        n if n == 3 + usize::from(pending) => {
                            assert!(form.focus == Field::Password);
                            assert_eq!(form.answer, "x");
                            assert_eq!(form.notice, if pending { "PAM notice" } else { "" });
                            assert_eq!(form.verifying, pending);
                            KeyCode::Esc
                        }
                        n if n == 4 + usize::from(pending) => {
                            assert!(form.focus == Field::Password);
                            assert!(form.answer.is_empty());
                            assert_eq!(form.verifying, pending);
                            assert!(!cancelled.get());
                            assert!(form.notice.is_empty());
                            KeyCode::Esc
                        }
                        _ => {
                            assert!(form.focus == Field::Password);
                            assert!(form.answer.is_empty());
                            if form.verifying {
                                return Ok(None);
                            }
                            assert_eq!(cancelled.get(), pending);
                            assert_eq!(form.notice, if pending { "incorrect" } else { "" });
                            return Err("test finished".into());
                        }
                    };
                    step += 1;
                    Ok(Some(KeyEvent::new(code, KeyModifiers::NONE)))
                },
            );
            assert_eq!(result.unwrap_err().to_string(), "test finished");
        }
    }

    #[test]
    fn pam_notices_from_the_initial_secret_prompt_are_shown_on_each_attempt() -> Result<()> {
        let attempt = Cell::new(0);
        let transport = TestTransport::new(|message: Value| {
            Ok(match message["type"].as_str().unwrap() {
                "create_session" => {
                    attempt.set(attempt.get() + 1);
                    json!({"type":"auth_message", "auth_message_type":"secret",
                        "auth_message":format!("PAM notice {}\nPassword:", attempt.get())})
                }
                "post_auth_message_response" if attempt.get() == 1 => {
                    json!({"type":"error","error_type":"auth_error","description":"incorrect"})
                }
                "post_auth_message_response" | "cancel_session" | "start_session" => {
                    json!({"type":"success"})
                }
                _ => panic!("unexpected request"),
            })
        });
        let mut keys = [
            KeyCode::Enter,
            KeyCode::Right,
            KeyCode::Down,
            KeyCode::Char('x'),
            KeyCode::Enter,
            KeyCode::Enter,
        ]
        .into_iter();
        let mut notices = Vec::new();
        login_with_keys(
            demo_history(),
            transport,
            &sessions::load(true, None),
            true,
            &Settings::default(),
            |form, _| {
                if form.verifying {
                    notices.push(form.notice.clone());
                    return Ok(None);
                }
                if attempt.get() == 1 {
                    assert_eq!(form.notice, "PAM notice 1\nincorrect");
                }
                Ok(Some(KeyEvent::new(
                    keys.next().expect("login should finish"),
                    KeyModifiers::NONE,
                )))
            },
        )?;
        assert_eq!(notices, ["PAM notice 1", "PAM notice 2"]);
        Ok(())
    }
}

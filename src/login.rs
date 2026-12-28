use crate::{
    config::Settings,
    form::{Field, Form, Prompt},
    screen::Screen,
    sessions::Session,
    state::State,
    Result,
};
use crossterm::event::{KeyCode, KeyModifiers};
use serde_json::{json, Value};
use std::process::Command;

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

pub(crate) fn login(
    screen: &mut Screen,
    settings: &Settings,
    mut send: impl FnMut(Value) -> Result<Value>,
    sessions: &[Session],
    mut state: State,
) -> Result<()> {
    let accounts = if settings.state.is_none() {
        vec!["demo".into(), "guest".into()]
    } else {
        users()
    };
    let default_session = sessions
        .iter()
        .position(|s| s.id.eq_ignore_ascii_case(&settings.default_session));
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
                    if let Some(path) = &settings.state {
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
                    form.answer.clear();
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
                    let answer = matches!(prompt, Prompt::Text { .. })
                        .then(|| std::mem::take(&mut form.answer));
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
                    && !form.retry
                    && !matches!(form.prompt, Some(Prompt::Notice)) =>
            {
                form.answer.push(ch)
            }
            _ => {}
        }
    }
}

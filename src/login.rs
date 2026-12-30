use crate::{
    config::Settings,
    form::{Field, Form, Prompt},
    screen::Screen,
    sessions::Session,
    state::State,
    Result,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{json, Value};
use std::{ffi::CStr, sync::Mutex};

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

// Called only on Enter in the password field. The first secret prompt can
// consume the password already typed for this submission.
fn submit(form: &mut Form, send: &mut impl FnMut(Value) -> Result<Value>) -> Result<Value> {
    let answer = match form.prompt.take() {
        Some(Prompt::Text { .. }) => Some(std::mem::take(&mut form.answer)),
        Some(Prompt::Notice) => None,
        None => {
            let reply = send(json!({"type":"create_session","username":form.user}))?;
            if reply["type"] != "auth_message" || reply["auth_message_type"] != "secret" {
                return Ok(reply);
            }
            Some(std::mem::take(&mut form.answer))
        }
    };
    send(json!({"type":"post_auth_message_response","response":answer}))
}

pub(crate) fn login(
    screen: &mut Screen,
    settings: &Settings,
    send: impl FnMut(Value) -> Result<Value>,
    sessions: &[Session],
    preview: bool,
) -> Result<()> {
    login_with_keys(settings, send, sessions, preview, |form, redraw| {
        screen.key(form, sessions, redraw)
    })
}

fn login_with_keys(
    settings: &Settings,
    mut send: impl FnMut(Value) -> Result<Value>,
    sessions: &[Session],
    preview: bool,
    mut read_key: impl FnMut(&Form, bool) -> Result<KeyEvent>,
) -> Result<()> {
    let mut state = if preview {
        State::default()
    } else {
        State::load()
    };
    let accounts = if preview {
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
        session_slide: Default::default(),
        user: state.last_user.clone(),
        user_edit: None,
        user_typed: false,
        user_slide: Default::default(),
        answer: String::new(),
        prompt: None,
        notice: String::new(),
        retry: false,
    };
    let mut reply: Option<Value> = None;
    let mut redraw_ui = true;
    loop {
        if let Some(mut reply) = reply.take() {
            redraw_ui = true;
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
                    if !preview {
                        state.last_user = form.user;
                        state
                            .sessions
                            .insert(state.last_user.clone(), session.id.clone());
                        if let Err(error) = state.save() {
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

        let key = match read_key(&form, redraw_ui) {
            Ok(key) => key,
            Err(error) => {
                let _ = form.cancel(&mut send);
                return Err(error);
            }
        };
        redraw_ui = true;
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
            redraw_ui = key.code == KeyCode::Esc || form.user_edit.is_some();
            if let Some(draft) = form.user_edit.take() {
                let old_user = form.user.clone();
                form.change_user(draft.trim().into(), &mut send)?;
                form.user_typed = true;
                if form.user != old_user && !form.session_picked {
                    form.select_session(preferred(&form.user), false);
                }
            }
            form.focus = target;
            continue;
        }

        match (form.focus, key.code) {
            (Field::Session, KeyCode::Left | KeyCode::Right) => {
                let left = key.code == KeyCode::Left;
                form.select_session(cycle(form.session, sessions.len(), !left), left);
                form.session_picked = true;
            }
            (Field::User, KeyCode::Left | KeyCode::Right) => {
                let left = key.code == KeyCode::Left;
                let was_editing = form.user_edit.take().is_some();
                let index = accounts.iter().position(|user| user == &form.user);
                if let Some(index) = cycle(index, accounts.len(), !left) {
                    if was_editing || form.user_typed || form.user != accounts[index] {
                        form.user_slide.advance(left);
                    }
                    form.change_user(accounts[index].clone(), &mut send)?;
                    form.user_typed = false;
                    if !form.session_picked {
                        form.select_session(preferred(&form.user), left);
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
                reply = Some(submit(&mut form, &mut send)?);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Connection;
    use std::cell::{Cell, RefCell};

    #[test]
    fn moving_focus_and_typing_do_not_start_authentication() -> Result<()> {
        let mut keys = [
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
        let mut preview = Connection::Preview;
        login_with_keys(
            &Settings::default(),
            |message| {
                requests
                    .borrow_mut()
                    .push(message["type"].as_str().unwrap().to_owned());
                preview.send(message)
            },
            &crate::sessions::load(true, None),
            true,
            |_, _| {
                assert!(requests.borrow().is_empty());
                Ok(KeyEvent::new(
                    keys.next().expect("demo login should finish"),
                    KeyModifiers::NONE,
                ))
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
            &Settings::default(),
            |message| {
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
            },
            &crate::sessions::load(true, None),
            true,
            |form, _| {
                let code = keys.next().expect("login should finish");
                if requests.get() > 0 {
                    assert_eq!(requests.get(), 2);
                    assert!(matches!(form.prompt, Some(Prompt::Text { .. })));
                }
                Ok(KeyEvent::new(code, KeyModifiers::NONE))
            },
        )?;
        assert_eq!(requests.get(), 4);
        Ok(())
    }
}

use super::sessions::parse_command;
use crate::Result;
use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Field {
    Session,
    User,
    Password,
}

impl Field {
    pub(crate) fn row(self) -> usize {
        match self {
            Self::Session => 0,
            Self::User => 1,
            Self::Password => 2,
        }
    }

    pub(crate) fn step(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::Session, true) | (Self::Password, false) => Self::User,
            (Self::User, true) | (Self::Session, false) => Self::Password,
            (Self::Password, true) | (Self::User, false) => Self::Session,
        }
    }
}

pub(crate) fn prompt_parts(message: &str) -> (&str, &str) {
    let message = message.trim_end();
    message.rsplit_once('\n').unwrap_or(("", message))
}

pub(crate) enum Prompt {
    Text { label: String, secret: bool },
    Notice,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct SelectionSlide {
    revision: u64,
    pub(crate) left: bool,
}

impl SelectionSlide {
    pub(crate) fn advance(&mut self, left: bool) {
        self.revision = self.revision.wrapping_add(1);
        self.left = left;
    }
}

pub(crate) struct Form {
    pub(crate) focus: Field,
    pub(crate) session: Option<usize>,
    pub(crate) session_command: Option<Vec<String>>,
    pub(crate) session_edit: Option<String>,
    pub(crate) session_picked: bool,
    pub(crate) session_slide: SelectionSlide,
    pub(crate) user: String,
    pub(crate) user_edit: Option<String>,
    pub(crate) user_typed: bool,
    pub(crate) user_slide: SelectionSlide,
    pub(crate) answer: String,
    pub(crate) masked_answer: String,
    pub(crate) prompt: Option<Prompt>,
    pub(crate) notice: String,
    pub(crate) new_notice_batch: bool,
    pub(crate) verifying: bool,
}

impl Form {
    pub(crate) fn select_session(&mut self, session: Option<usize>, left: bool) {
        if self.session_command.take().is_some() || self.session != session {
            self.session = session;
            self.session_slide.advance(left);
        }
    }

    pub(crate) fn has_session(&self) -> bool {
        self.session.is_some() || self.session_command.is_some()
    }

    pub(crate) fn commit_session_edit(&mut self) -> bool {
        if let Some(draft) = &self.session_edit {
            let Some(args) = parse_command(draft) else {
                self.add_notice("Invalid session command. Check the executable and quoting.");
                return false;
            };
            self.session = None;
            self.session_edit = None;
            self.session_command = (!args.is_empty()).then_some(args);
            self.session_picked = true;
        }
        true
    }

    pub(crate) fn change_user(
        &mut self,
        user: String,
        send: &mut impl FnMut(Value) -> Result<Value>,
    ) -> Result<()> {
        if self.user != user {
            // A password typed before any user selection belongs to the first user.
            if !self.user.is_empty() {
                self.cancel(send)?;
            }
            self.user = user;
        }
        Ok(())
    }

    pub(crate) fn cancel(&mut self, send: &mut impl FnMut(Value) -> Result<Value>) -> Result<()> {
        if self.prompt.take().is_some() {
            send(json!({"type":"cancel_session"}))?;
        }
        self.clear_answer();
        Ok(())
    }

    pub(crate) fn clear_answer(&mut self) {
        self.answer.clear();
        self.masked_answer.clear();
    }

    pub(crate) fn pop_answer(&mut self) -> bool {
        self.masked_answer.pop();
        self.answer.pop().is_some()
    }

    pub(crate) fn push_answer(&mut self, ch: char, mask: &[char]) {
        self.answer.push(ch);
        if !mask.is_empty() {
            let index = if mask.len() == 1 {
                0
            } else {
                mask_index(mask.len())
            };
            self.masked_answer.push(mask[index]);
        }
    }

    pub(crate) fn add_notice(&mut self, notice: &str) {
        if notice.is_empty() {
            return;
        }
        if std::mem::take(&mut self.new_notice_batch) {
            self.notice.clear();
        }
        if notice == self.notice {
            return;
        }
        if !self.notice.is_empty() {
            self.notice.push('\n');
        }
        self.notice.push_str(notice);
    }

    pub(crate) fn show_prompt(&mut self, reply: &Value) -> Result<()> {
        let message = reply["auth_message"].as_str().unwrap_or("").trim_end();
        self.prompt = Some(match reply["auth_message_type"].as_str() {
            Some("info" | "error") => {
                self.add_notice(message);
                Prompt::Notice
            }
            Some(kind @ ("secret" | "visible")) => {
                if kind == "visible" {
                    // A password draft must never become a visible PAM response.
                    self.clear_answer();
                }
                let (notice, label) = prompt_parts(message);
                self.add_notice(notice);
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

// Sample uniformly from the configured candidates using the Linux random source.
fn mask_index(len: usize) -> usize {
    let len = len as u32;
    let threshold = len.wrapping_neg() % len;
    loop {
        let mut bytes = [0u8; 4];
        // SAFETY: The buffer is writable for the entire supplied length.
        let read =
            unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), libc::GRND_NONBLOCK) };
        if read != bytes.len() as isize {
            return 0;
        }
        let value = u32::from_ne_bytes(bytes);
        if value >= threshold {
            return (value % len) as usize;
        }
    }
}

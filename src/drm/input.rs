use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rustix::event::{poll, PollFd, PollFlags};
use std::{
    fs::File,
    io::{self, Read},
    time::{Duration, Instant},
};

const ESCAPE_WAIT: Duration = Duration::from_millis(20);

pub(super) struct Input {
    tty: File,
    bytes: Vec<u8>,
    pending_since: Option<Instant>,
}

impl Input {
    pub(super) fn open() -> io::Result<Self> {
        Ok(Self {
            tty: File::open("/dev/tty")?,
            bytes: Vec::new(),
            pending_since: None,
        })
    }

    pub(super) fn read(&mut self, timeout: Duration) -> io::Result<Option<KeyEvent>> {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            let expired = self
                .pending_since
                .is_some_and(|since| now - since >= ESCAPE_WAIT);
            if let Some((length, key)) = decode(&self.bytes, expired) {
                self.bytes.drain(..length);
                self.pending_since = (!self.bytes.is_empty()).then_some(now);
                if key.is_some() {
                    return Ok(key);
                }
                continue;
            }
            let remaining = deadline.saturating_duration_since(now);
            let wait = self.pending_since.map_or(remaining, |since| {
                remaining.min(ESCAPE_WAIT.saturating_sub(now - since))
            });
            let milliseconds = wait.as_millis() as i32 + i32::from(!wait.is_zero());
            let mut fd = [PollFd::new(&self.tty, PollFlags::IN)];
            match poll(&mut fd, milliseconds) {
                Ok(0)
                    if !expired
                        && self
                            .pending_since
                            .is_some_and(|since| since.elapsed() >= ESCAPE_WAIT) =>
                {
                    continue
                }
                Ok(0) | Err(rustix::io::Errno::INTR) => return Ok(None),
                Ok(_) => {}
                Err(error) => return Err(error.into()),
            }
            if fd[0]
                .revents()
                .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
            {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "terminal disconnected",
                ));
            }
            let mut input = [0; 64];
            let count = match self.tty.read(&mut input) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "terminal disconnected",
                    ))
                }
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(None),
                Err(error) => return Err(error),
            };
            self.bytes.extend_from_slice(&input[..count]);
            self.pending_since = Some(Instant::now());
        }
    }
}

fn decode(bytes: &[u8], expired: bool) -> Option<(usize, Option<KeyEvent>)> {
    let first = *bytes.first()?;
    if first != 0x1b {
        return decode_char(bytes).or_else(|| expired.then_some((1, None)));
    }
    let Some(&second) = bytes.get(1) else {
        return expired.then(|| event(1, KeyCode::Esc, KeyModifiers::NONE));
    };
    if second == b'[' || second == b'O' {
        let start = if bytes.starts_with(b"\x1b[[") { 3 } else { 2 };
        if let Some(end) = bytes
            .iter()
            .enumerate()
            .skip(start)
            .find_map(|(index, byte)| (0x40..=0x7e).contains(byte).then_some(index))
        {
            let sequence = &bytes[1..=end];
            return Some((end + 1, special(sequence)));
        }
        return (expired || bytes.len() >= 32).then_some((bytes.len(), None));
    }
    decode_char(&bytes[1..])
        .map(|(length, key)| {
            (
                length + 1,
                key.map(|mut key| {
                    key.modifiers.insert(KeyModifiers::ALT);
                    key
                }),
            )
        })
        .or_else(|| expired.then_some((bytes.len(), None)))
}

fn event(length: usize, code: KeyCode, modifiers: KeyModifiers) -> (usize, Option<KeyEvent>) {
    (length, Some(KeyEvent::new(code, modifiers)))
}

fn decode_char(bytes: &[u8]) -> Option<(usize, Option<KeyEvent>)> {
    let none = KeyModifiers::NONE;
    Some(match bytes[0] {
        b'\r' => event(1, KeyCode::Enter, none),
        b'\t' => event(1, KeyCode::Tab, none),
        8 | 127 => event(1, KeyCode::Backspace, none),
        // The default Linux console keymap maps Print Screen to Control_backslash.
        0x1c => event(1, KeyCode::PrintScreen, none),
        code @ 1..=26 => event(
            1,
            KeyCode::Char(char::from(b'a' + code - 1)),
            KeyModifiers::CONTROL,
        ),
        code @ 0x20..=0x7e => event(1, KeyCode::Char(char::from(code)), none),
        lead @ 0xc2..=0xf4 => {
            let width = if lead < 0xe0 {
                2
            } else if lead < 0xf0 {
                3
            } else {
                4
            };
            let bytes = bytes.get(..width)?;
            match std::str::from_utf8(bytes)
                .ok()
                .and_then(|text| text.chars().next())
            {
                Some(ch) => event(width, KeyCode::Char(ch), none),
                None => (1, None),
            }
        }
        _ => (1, None),
    })
}

fn special(sequence: &[u8]) -> Option<KeyEvent> {
    let kind = sequence[0];
    let final_byte = *sequence.last()?;
    let mut modifiers = KeyModifiers::NONE;
    let code = match sequence {
        [b'[', b'[', b'A'..=b'E'] => KeyCode::F(final_byte - b'A' + 1),
        b"[P" => KeyCode::Pause,
        b"[57361u" => KeyCode::PrintScreen,
        b"[57362u" => KeyCode::Pause,
        b"[Z" => {
            modifiers = KeyModifiers::SHIFT;
            KeyCode::BackTab
        }
        _ => {
            let parameters = std::str::from_utf8(&sequence[1..sequence.len() - 1]).ok()?;
            let (number, modifier) = match parameters.split_once(';') {
                Some((number, modifier)) => {
                    (number, Some(modifier.parse::<u8>().ok()?.checked_sub(1)?))
                }
                None => (parameters, None),
            };
            if let Some(bits) = modifier {
                if bits > 7 {
                    return None;
                }
                if bits & 1 != 0 {
                    modifiers.insert(KeyModifiers::SHIFT);
                }
                if bits & 2 != 0 {
                    modifiers.insert(KeyModifiers::ALT);
                }
                if bits & 4 != 0 {
                    modifiers.insert(KeyModifiers::CONTROL);
                }
            }
            match (kind, final_byte, number) {
                (b'[', b'~', "1" | "7") => KeyCode::Home,
                (b'[', b'~', "2") => KeyCode::Insert,
                (b'[', b'~', "3") => KeyCode::Delete,
                (b'[', b'~', "4" | "8") => KeyCode::End,
                (b'[', b'~', "5") => KeyCode::PageUp,
                (b'[', b'~', "6") => KeyCode::PageDown,
                (b'[', b'~', number) => {
                    let numbers = [
                        11, 12, 13, 14, 15, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29, 31, 32, 33,
                        34, 42, 43, 44, 45,
                    ];
                    let number = number.parse::<u8>().ok()?;
                    KeyCode::F(
                        (numbers.iter().position(|&candidate| candidate == number)? + 1) as u8,
                    )
                }
                (b'[' | b'O', b'A', "" | "1") => KeyCode::Up,
                (b'[' | b'O', b'B', "" | "1") => KeyCode::Down,
                (b'[' | b'O', b'C', "" | "1") => KeyCode::Right,
                (b'[' | b'O', b'D', "" | "1") => KeyCode::Left,
                (b'[' | b'O', b'H', "" | "1") => KeyCode::Home,
                (b'[' | b'O', b'F', "" | "1") => KeyCode::End,
                (b'O', b'P'..=b'S', "" | "1") | (b'[', b'P'..=b'S', "1") => {
                    KeyCode::F(final_byte - b'P' + 1)
                }
                _ => return None,
            }
        }
    };
    Some(KeyEvent::new(code, modifiers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{config::Settings, keybinds::Action};

    #[test]
    fn linux_console_pause_never_dispatches_f1() {
        let bindings = Settings::default().keybinds;
        let (_, pause) = decode(b"\x1b[P", false).unwrap();
        let (_, f1) = decode(b"\x1b[[A", false).unwrap();
        assert_eq!(pause.unwrap().code, KeyCode::Pause);
        assert_eq!(bindings.action(pause.unwrap()), None);
        assert_eq!(bindings.action(f1.unwrap()), Some(Action::Shutdown));
    }

    #[test]
    fn recognizes_console_print_and_partial_input() {
        let bindings = Settings::default().keybinds;
        let (_, f12) = decode(b"\x1b[24~", false).unwrap();
        assert_eq!(bindings.action(f12.unwrap()), Some(Action::Capture));
        for bytes in [b"\x1c".as_slice(), b"\x1b[57361u"] {
            let (length, print) = decode(bytes, false).unwrap();
            assert_eq!(length, bytes.len());
            assert_eq!(print.unwrap().code, KeyCode::PrintScreen);
            assert_eq!(bindings.action(print.unwrap()), None);
        }
        assert!(decode(b"\x1b[[", false).is_none());
        assert!(decode(&"あ".as_bytes()[..2], false).is_none());
        assert_eq!(
            decode("あ".as_bytes(), false).unwrap().1.unwrap().code,
            KeyCode::Char('あ')
        );
        assert_eq!(decode(b"\x1b", true).unwrap().1.unwrap().code, KeyCode::Esc);
    }
}

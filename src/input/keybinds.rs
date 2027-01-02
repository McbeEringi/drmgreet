use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::collections::HashSet;

// Crossterm has no brightness variants. These codes are outside the XKB F1–F35 range.
pub(super) const BRIGHTNESS_UP: KeyCode = KeyCode::F(36);
pub(super) const BRIGHTNESS_DOWN: KeyCode = KeyCode::F(37);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Action {
    FocusNext,
    FocusPrev,
    FocusSession,
    FocusUser,
    FocusPassword,
    ChoicePrev,
    ChoiceNext,
    Confirm,
    Backspace,
    Cancel,
    Quit,
    Command(String),
    Capture,
    Insert(char),
}

impl Action {
    pub(crate) const NAMED: [(&'static str, Self); 12] = [
        ("focus-next", Self::FocusNext),
        ("focus-prev", Self::FocusPrev),
        ("focus-session", Self::FocusSession),
        ("focus-user", Self::FocusUser),
        ("focus-password", Self::FocusPassword),
        ("choice-prev", Self::ChoicePrev),
        ("choice-next", Self::ChoiceNext),
        ("confirm", Self::Confirm),
        ("backspace", Self::Backspace),
        ("cancel", Self::Cancel),
        ("quit", Self::Quit),
        ("capture", Self::Capture),
    ];

    pub(crate) fn named(name: &str) -> Option<Self> {
        if let Some(id) = name
            .strip_prefix("cmd.")
            .or_else(|| matches!(name, "shutdown" | "reboot").then_some(name))
        {
            return Some(Self::Command(id.into()));
        }
        Self::NAMED
            .iter()
            .find_map(|(label, action)| (*label == name).then(|| action.clone()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key(KeyCode, KeyModifiers);

impl Key {
    fn new(mut code: KeyCode, mut modifiers: KeyModifiers) -> Self {
        if code == KeyCode::BackTab {
            code = KeyCode::Tab;
            modifiers.insert(KeyModifiers::SHIFT);
        }
        if let KeyCode::Char(ch) = code {
            code = KeyCode::Char(ch.to_ascii_lowercase());
        }
        Self(code, modifiers)
    }

    pub(crate) fn parse(binding: &str) -> Option<Self> {
        let mut parts = binding.split('+').peekable();
        let mut modifiers = KeyModifiers::NONE;
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                let modifier = match part.to_ascii_lowercase().as_str() {
                    "ctrl" => KeyModifiers::CONTROL,
                    "alt" => KeyModifiers::ALT,
                    "shift" => KeyModifiers::SHIFT,
                    _ => return None,
                };
                if modifiers.contains(modifier) {
                    return None;
                }
                modifiers.insert(modifier);
                continue;
            }
            let name = part.to_ascii_lowercase();
            let code = match name.as_str() {
                "up" => KeyCode::Up,
                "down" => KeyCode::Down,
                "left" => KeyCode::Left,
                "right" => KeyCode::Right,
                "tab" => KeyCode::Tab,
                "backtab" => KeyCode::BackTab,
                "enter" => KeyCode::Enter,
                "esc" => KeyCode::Esc,
                "backspace" => KeyCode::Backspace,
                "delete" => KeyCode::Delete,
                "insert" => KeyCode::Insert,
                "print" => KeyCode::PrintScreen,
                "pause" => KeyCode::Pause,
                "xf86monbrightnessup" => BRIGHTNESS_UP,
                "xf86monbrightnessdown" => BRIGHTNESS_DOWN,
                "home" => KeyCode::Home,
                "end" => KeyCode::End,
                "pageup" => KeyCode::PageUp,
                "pagedown" => KeyCode::PageDown,
                "space" => KeyCode::Char(' '),
                "plus" => KeyCode::Char('+'),
                name if name.len() == 1 => KeyCode::Char(name.chars().next()?),
                name => {
                    let number = name.strip_prefix('f')?.parse().ok()?;
                    if !(1..=24).contains(&number) {
                        return None;
                    }
                    KeyCode::F(number)
                }
            };
            if let KeyCode::Char(ch) = code {
                if ch.is_ascii_control()
                    || !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    return None;
                }
            }
            return Some(Self::new(code, modifiers));
        }
        None
    }
}

#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct Keybinds(Vec<(Key, Action, String)>);

impl Keybinds {
    pub(crate) fn replace(
        &mut self,
        actions: &HashSet<Action>,
        overrides: Vec<(Key, Action, String)>,
    ) -> crate::Result<()> {
        self.0.retain(|(_, action, _)| !actions.contains(action));
        for (key, action, label) in overrides {
            if self.0.iter().any(|(bound, _, _)| *bound == key) {
                return Err(format!("keybinds: conflicting key {label:?}").into());
            }
            self.0.push((key, action, label));
        }
        Ok(())
    }

    pub(crate) fn labels(&self, action: &Action) -> impl Iterator<Item = &str> {
        let action = action.clone();
        self.0
            .iter()
            .filter_map(move |(_, bound, label)| (*bound == action).then_some(label.as_str()))
    }

    pub(crate) fn command_ids(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|(_, action, _)| match action {
            Action::Command(id) => Some(id.as_str()),
            _ => None,
        })
    }

    pub(crate) fn action(&self, event: KeyEvent) -> Option<Action> {
        if event.kind == KeyEventKind::Release {
            return None;
        }
        let key = Key::new(event.code, event.modifiers);
        if let Some((_, action, _)) = self.0.iter().find(|(bound, _, _)| *bound == key) {
            return (!matches!(
                action,
                Action::Confirm | Action::Command(_) | Action::Capture
            ) || event.kind != KeyEventKind::Repeat)
                .then(|| action.clone());
        }
        if let KeyCode::Char(ch) = event.code {
            if !event.modifiers.contains(KeyModifiers::CONTROL) && !ch.is_control() {
                return Some(Action::Insert(ch));
            }
        }
        None
    }
}

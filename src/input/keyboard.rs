use crate::{config::KeyboardSettings, event_log, ui::log as ui_log};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::{collections::HashMap, env, ffi::OsString, io, time::Duration};
use xkbcommon::xkb::{self, compose, keysyms::*};
use zbus::zvariant::OwnedValue;

const LOCALE_SERVICE: &str = "org.freedesktop.locale1";

pub(crate) fn system_layout() -> KeyboardSettings {
    let read = async {
        let bus = zbus::Connection::system().await?;
        let message = bus
            .call_method(
                Some(LOCALE_SERVICE),
                "/org/freedesktop/locale1",
                Some("org.freedesktop.DBus.Properties"),
                "GetAll",
                &(LOCALE_SERVICE,),
            )
            .await?;
        let mut values = message
            .body()
            .deserialize::<HashMap<String, OwnedValue>>()?;
        let mut string = |key| {
            String::try_from(values.remove(key)?)
                .ok()
                .filter(|value| !value.contains('\0'))
        };
        Ok::<_, zbus::Error>(KeyboardSettings {
            layout: string("X11Layout").filter(|value| !value.is_empty()),
            model: string("X11Model").filter(|value| !value.is_empty()),
            variant: string("X11Variant"),
            options: string("X11Options"),
        })
    };
    futures_lite::future::block_on(futures_lite::future::race(read, async {
        async_io::Timer::after(Duration::from_millis(100)).await;
        Err(zbus::Error::Failure(
            "keyboard settings lookup timed out".into(),
        ))
    }))
    .unwrap_or_else(|error| {
        event_log::log(format_args!("could not read system XKB settings: {error}"));
        KeyboardSettings::default()
    })
}

pub(super) struct Keyboard {
    keymap: xkb::Keymap,
    state: xkb::State,
    compose: Option<compose::State>,
}

impl Keyboard {
    pub(super) fn open(config: &KeyboardSettings, system: KeyboardSettings) -> io::Result<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let layout = config
            .layout
            .as_deref()
            .or(system.layout.as_deref())
            .unwrap_or("");
        let model = config
            .model
            .as_deref()
            .or(system.model.as_deref())
            .unwrap_or("");
        // A variant belongs to its layout. An explicit layout starts with its base variant.
        let variant = config
            .variant
            .as_deref()
            .or_else(|| {
                if config.layout.is_none() {
                    system.variant.as_deref()
                } else {
                    None
                }
            })
            .unwrap_or("");
        let options = config.options.clone().or(system.options);
        let keymap = xkb::Keymap::new_from_names(
            &context, "", model, layout, variant, options, xkb::KEYMAP_COMPILE_NO_FLAGS,
        ).or_else(|| {
            ui_log::report(format!("drmgreet: could not compile XKB layout {layout:?}, variant {variant:?}. Using XKB defaults."));
            xkb::Keymap::new_from_names(
                &context, "", "", "", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS,
            )
        }).ok_or_else(|| io::Error::other("could not compile the default XKB keymap (check xkeyboard-config)"))?;
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .into_iter()
            .find_map(|name| env::var_os(name).filter(|value| !value.is_empty()))
            .unwrap_or_else(|| OsString::from("C"));
        let compose = compose::Table::new_from_locale(&context, &locale, compose::COMPILE_NO_FLAGS)
            .ok()
            .map(|table| compose::State::new(&table, compose::STATE_NO_FLAGS));
        Ok(Self {
            state: xkb::State::new(&keymap),
            keymap,
            compose,
        })
    }

    pub(super) fn reset(&mut self) {
        self.state = xkb::State::new(&self.keymap);
        if let Some(compose) = &mut self.compose {
            compose.reset();
        }
    }

    pub(super) fn vt_switch(&self, code: u32) -> Option<u32> {
        if !self
            .state
            .mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE)
            || !self
                .state
                .mod_name_is_active(xkb::MOD_NAME_ALT, xkb::STATE_MODS_EFFECTIVE)
        {
            return None;
        }
        // Physical Linux F keys remain usable even when the selected XKB layout remaps them.
        match code {
            59..=68 => Some(code - 58),
            87..=88 => Some(code - 76),
            _ => None,
        }
    }

    pub(super) fn repeats(&self, code: u32) -> bool {
        self.keymap.key_repeats(xkb::Keycode::new(code + 8))
    }

    pub(super) fn update(&mut self, code: u32, direction: xkb::KeyDirection) {
        self.state
            .update_key(xkb::Keycode::new(code + 8), direction);
    }

    pub(super) fn press(&mut self, code: u32) -> Vec<KeyEvent> {
        let key = xkb::Keycode::new(code + 8);
        let sym = self.state.key_get_one_sym(key);
        let mut modifiers = KeyModifiers::NONE;
        for (name, flag) in [
            (xkb::MOD_NAME_SHIFT, KeyModifiers::SHIFT),
            (xkb::MOD_NAME_CTRL, KeyModifiers::CONTROL),
            (xkb::MOD_NAME_ALT, KeyModifiers::ALT),
            (xkb::MOD_NAME_LOGO, KeyModifiers::SUPER),
        ] {
            if self
                .state
                .mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE)
                && (flag == KeyModifiers::SHIFT
                    || !self
                        .state
                        .mod_index_is_consumed(key, self.keymap.mod_get_index(name)))
            {
                modifiers.insert(flag);
            }
        }
        // Ctrl+Alt+Fn is also handled by the kernel console for VT switching.
        if (KEY_F1..=KEY_F35).contains(&sym.raw())
            && modifiers.contains(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return Vec::new();
        }
        if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) {
            if let Some(compose) = &mut self.compose {
                compose.feed(sym);
                match compose.status() {
                    compose::Status::Composing => return Vec::new(),
                    compose::Status::Composed => {
                        let text = compose.utf8().unwrap_or_default();
                        compose.reset();
                        return text
                            .chars()
                            .filter(|ch| !ch.is_control())
                            .map(|ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                            .collect();
                    }
                    compose::Status::Cancelled => {
                        compose.reset();
                        return Vec::new();
                    }
                    compose::Status::Nothing => {}
                }
            }
        }
        keysym_code(sym)
            .map(|code| KeyEvent::new(code, modifiers))
            .into_iter()
            .collect()
    }
}

#[allow(non_upper_case_globals)] // These identifiers match the XKB keysym names.
fn keysym_code(sym: xkb::Keysym) -> Option<KeyCode> {
    Some(match sym.raw() {
        KEY_Return | KEY_KP_Enter => KeyCode::Enter,
        KEY_Tab | KEY_KP_Tab => KeyCode::Tab,
        KEY_ISO_Left_Tab => KeyCode::BackTab,
        KEY_Escape => KeyCode::Esc,
        KEY_BackSpace => KeyCode::Backspace,
        KEY_Delete | KEY_KP_Delete => KeyCode::Delete,
        KEY_Insert | KEY_KP_Insert => KeyCode::Insert,
        KEY_Home | KEY_KP_Home => KeyCode::Home,
        KEY_End | KEY_KP_End => KeyCode::End,
        KEY_Left | KEY_KP_Left => KeyCode::Left,
        KEY_Right | KEY_KP_Right => KeyCode::Right,
        KEY_Up | KEY_KP_Up => KeyCode::Up,
        KEY_Down | KEY_KP_Down => KeyCode::Down,
        KEY_Page_Up | KEY_KP_Page_Up => KeyCode::PageUp,
        KEY_Page_Down | KEY_KP_Page_Down => KeyCode::PageDown,
        KEY_Print | KEY_Sys_Req => KeyCode::PrintScreen,
        KEY_Pause | KEY_Break => KeyCode::Pause,
        KEY_XF86MonBrightnessUp => super::keybinds::BRIGHTNESS_UP,
        KEY_XF86MonBrightnessDown => super::keybinds::BRIGHTNESS_DOWN,
        number @ KEY_F1..=KEY_F35 => KeyCode::F((number - KEY_F1 + 1) as u8),
        _ => {
            KeyCode::Char(char::from_u32(xkb::keysym_to_utf32(sym)).filter(|ch| !ch.is_control())?)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Settings, input::keybinds::Action};
    use xkbcommon::xkb::KeyDirection;

    fn keyboard(layout: &str) -> io::Result<Keyboard> {
        Keyboard::open(
            &KeyboardSettings {
                layout: Some(layout.into()),
                model: Some("pc105".into()),
                options: Some(String::new()),
                ..KeyboardSettings::default()
            },
            KeyboardSettings::default(),
        )
    }

    #[test]
    fn preserves_shortcuts_and_distinguishes_pause_print_and_f1() -> io::Result<()> {
        let mut keyboard = keyboard("us")?;
        let bindings = Settings::default().keybinds;
        assert_eq!(keyboard.press(119)[0].code, KeyCode::Pause);
        assert_eq!(bindings.action(keyboard.press(119)[0]), None);
        let print = keyboard.press(99)[0];
        assert_eq!(print.code, KeyCode::PrintScreen);
        assert_eq!(bindings.action(print), Some(Action::Capture));
        assert_eq!(
            bindings.action(keyboard.press(59)[0]),
            Some(Action::Command("shutdown".into()))
        );

        keyboard.update(29, KeyDirection::Down);
        assert_eq!(
            bindings.action(keyboard.press(36)[0]),
            Some(Action::FocusNext)
        );
        keyboard.reset();
        assert_eq!(
            bindings.action(keyboard.press(36)[0]),
            Some(Action::Insert('j'))
        );
        Ok(())
    }

    #[test]
    fn brightness_key_dispatches_a_named_command() -> crate::Result<()> {
        let settings = Settings::parse(
            r#"
cmd brighten { script "true"; }
keybinds { cmd.brighten "XF86MonBrightnessUp"; }
"#,
        )?;
        let mut keyboard = keyboard("us")?;
        assert_eq!(
            settings.keybinds.action(keyboard.press(225)[0]),
            Some(Action::Command("brighten".into()))
        );
        Ok(())
    }

    #[test]
    fn resolves_layout_and_shift_without_console_sequences() -> io::Result<()> {
        let mut keyboard = keyboard("jp")?;
        assert_eq!(keyboard.press(26)[0].code, KeyCode::Char('@'));
        keyboard.update(42, KeyDirection::Down);
        assert_eq!(keyboard.press(26)[0].code, KeyCode::Char('`'));
        assert_eq!(
            Settings::default().keybinds.action(keyboard.press(15)[0]),
            Some(Action::FocusPrev)
        );
        keyboard.update(42, KeyDirection::Up);
        assert_eq!(keyboard.press(26)[0].code, KeyCode::Char('@'));
        Ok(())
    }
}

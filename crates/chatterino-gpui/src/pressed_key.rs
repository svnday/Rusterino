//! GPUI's key presses, told as the hotkeys write them.

use chatterino_session::hotkeys::Press;
use gpui::{KeyDownEvent, Keystroke, Window};

/// Qt's name for a GPUI key (`KeySequence::toString`'s portable names).
fn qt_key_name(key: &str) -> Option<String> {
    Some(match key {
        "enter" => "Return".to_owned(),
        "escape" => "Esc".to_owned(),
        "pageup" => "PgUp".to_owned(),
        "pagedown" => "PgDown".to_owned(),
        "insert" => "Ins".to_owned(),
        "delete" => "Del".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "tab" => "Tab".to_owned(),
        "space" => "Space".to_owned(),
        "up" | "down" | "left" | "right" | "home" | "end" => {
            let mut chars = key.chars();
            let first = chars.next()?.to_ascii_uppercase();
            std::iter::once(first).chain(chars).collect()
        }
        // F1..F24.
        f if f.len() > 1 && f.starts_with('f') && f[1..].chars().all(|c| c.is_ascii_digit()) => {
            f.to_ascii_uppercase()
        }
        k => {
            let mut chars = k.chars();
            let only = chars.next().filter(|_| chars.next().is_none())?;
            chatterino_settings::hotkeys::upper_case(only).to_string()
        }
    })
}

/// A key press a hotkey can be on.
pub struct PressedKey {
    name: String,
    ctrl: bool,
    alt: bool,
    shift: bool,
    shifted_sign: bool,
}

impl PressedKey {
    /// `None` for keys without a Qt name, and with the Windows key held.
    /// GPUI gives a sign or an `Ö` typed with Shift without the Shift,
    /// so `shift_held` says whether it really was held.
    pub fn of(keystroke: &Keystroke, shift_held: bool) -> Option<Self> {
        let m = keystroke.modifiers;
        if m.platform || m.function {
            return None;
        }
        // Where it gives the key itself (`\\`), what was typed tells.
        let typed = keystroke
            .key_char
            .as_deref()
            .filter(|typed| {
                m.shift && chatterino_settings::hotkeys::is_sign(typed) && *typed != " "
            })
            .filter(|_| keystroke.key.chars().count() == 1);
        let name = qt_key_name(typed.unwrap_or(&keystroke.key))?;
        let shifted_sign = typed.is_some()
            || shift_held && !m.shift && chatterino_settings::hotkeys::is_sign(&name);
        Some(Self {
            name,
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift || shift_held || shifted_sign,
            shifted_sign,
        })
    }

    /// [`Self::of`] for a key pressed in a window. `typing`: a text field
    /// has the keys. AltGr then types its sign, though Windows tells it as
    /// Ctrl+Alt: a Polish `ń` isn't Ctrl+Alt+N.
    pub fn in_window(event: &KeyDownEvent, window: &Window, typing: bool) -> Option<Self> {
        let m = event.keystroke.modifiers;
        if typing && event.prefer_character_input && m.control && m.alt {
            return None;
        }
        Self::of(&event.keystroke, window.modifiers().shift)
    }

    pub fn press(&self) -> Press<'_> {
        Press {
            key: &self.name,
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            shifted_sign: self.shifted_sign,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    #[test]
    fn gpui_keys_get_qt_names() {
        assert_eq!(qt_key_name("a").as_deref(), Some("A"));
        assert_eq!(qt_key_name("f5").as_deref(), Some("F5"));
        assert_eq!(qt_key_name("pageup").as_deref(), Some("PgUp"));
        assert_eq!(qt_key_name("enter").as_deref(), Some("Return"));
        assert_eq!(qt_key_name("left").as_deref(), Some("Left"));
        assert_eq!(qt_key_name("+").as_deref(), Some("+"));
        assert_eq!(qt_key_name("shift"), None);
    }

    /// What a key press records, with Shift really held or not.
    fn recorded(key: &str, modifiers: Modifiers, shift_held: bool) -> Option<String> {
        let keystroke = Keystroke {
            modifiers,
            key: key.to_owned(),
            key_char: None,
        };
        Some(
            PressedKey::of(&keystroke, shift_held)?
                .press()
                .combo()
                .to_string(),
        )
    }

    #[test]
    fn key_presses_are_written_like_qt() {
        let ctrl = Modifiers::control();
        let recorded = |key: &str, modifiers, shift| recorded(key, modifiers, shift).unwrap();
        assert_eq!(recorded("a", ctrl, false), "Ctrl+A");
        assert_eq!(recorded("enter", Modifiers::none(), false), "Return");
        assert_eq!(recorded("escape", Modifiers::none(), false), "Esc");
        assert_eq!(recorded("ö", ctrl, false), "Ctrl+Ö");
        assert_eq!(recorded("Ö", ctrl, true), "Ctrl+Shift+Ö");
        assert_eq!(recorded("ß", ctrl, false), "Ctrl+ß");
        assert_eq!(recorded("f5", Modifiers::none(), false), "F5");
        assert_eq!(
            recorded("pageup", Modifiers::control_shift(), true),
            "Ctrl+Shift+PgUp"
        );
    }

    #[test]
    fn a_sign_typed_with_shift_keeps_the_shift() {
        // GPUI drops the Shift that made the sign.
        assert_eq!(
            recorded("|", Modifiers::none(), true).as_deref(),
            Some("Shift+|")
        );
        assert_eq!(
            recorded("+", Modifiers::control(), true).as_deref(),
            Some("Ctrl+Shift++")
        );
        assert_eq!(
            recorded("+", Modifiers::control(), false).as_deref(),
            Some("Ctrl++")
        );
        let unconverted = Keystroke {
            modifiers: Modifiers::shift(),
            key: "\\".to_owned(),
            key_char: Some("|".to_owned()),
        };
        let key = PressedKey::of(&unconverted, true).unwrap();
        assert_eq!(key.press().combo().to_string(), "Shift+|");
    }

    #[test]
    fn keys_that_cannot_be_hotkeys() {
        assert_eq!(recorded("a", Modifiers::command(), false), None);
        assert_eq!(recorded("shift", Modifiers::shift(), true), None);
    }
}

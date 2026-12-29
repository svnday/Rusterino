//! The stored hotkeys as actions, for any renderer:
//! which hotkey a key press is, and what it asks for. Each renderer
//! turns its key events into Qt key names and carries the actions out.

use std::collections::HashMap;

use chatterino_core::commands::{Command, CommandEnv, exec_custom_command};
use chatterino_settings::hotkeys::{Category, Hotkey, Hotkeys, KeyCombo, same_key, shifted_name};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowAction {
    OpenQuickSwitcher,
    /// `openFollowedChannels`.
    OpenFollowedChannels,
    /// `last`, `next`, `previous` or an index.
    OpenTab(String),
    HistoryBack,
    HistoryForward,
    /// `newTab`.
    NewTab,
    /// `removeTab`: closes the selected tab.
    RemoveTab,
    /// `newSplit`: a new split in the selected tab.
    NewSplit,
    /// `moveTab`: `next`, `previous` or an index.
    MoveTab(Option<String>),
    /// `setTabVisibility`: `on`, `off`, `toggle` or `liveOnly`.
    SetTabVisibility(Option<String>),
    /// `toggleLocalR9K`: show or hide similar messages.
    ToggleLocalR9K,
    /// `popup`: `split` or `window` (`None` without an argument).
    Popup(Option<String>),
    /// `changeMultichannelContext`: `next`, `prev` or an index; `None`
    /// when the hotkey has no argument.
    ChangeMultichannelContext(Option<String>),
    /// `setStreamerMode`: `on`, `off`, `toggle` or `auto`; `None` when
    /// the hotkey has no argument (toggle).
    SetStreamerMode(Option<String>),
    /// `reloadEmotes`: `channel`, `subscriber` or `None` for everything.
    ReloadEmotes(Option<String>),
    /// `openSettings`.
    OpenSettings,
    /// `zoom`: `in`, `out` or `reset`.
    Zoom(Option<String>),
    /// Any other split hotkey (`Split::addShortcuts`) for the focused
    /// split, with its arguments: the ones in [`SPLIT_ACTIONS`], and
    /// `showSearch`, `scrollPage`, `focus` and the like.
    Split(String, Vec<String>),
}

/// The split hotkeys that act like the split header's menu entries
/// (`Session::split_hotkey`).
pub const SPLIT_ACTIONS: &[&str] = &[
    "delete",
    "changeChannel",
    "reconnect",
    "pickFilters",
    "openInBrowser",
    "openInCustomPlayer",
    "openPlayerInBrowser",
    "openInStreamlink",
    "openViewerList",
    "clearMessages",
    "setChannelNotification",
    "setHighlightSounds",
    "openSubscriptionPage",
    "openModView",
    "createClip",
    "setModerationMode",
    "popupOverlay",
    "toggleOverlayInertia",
    "runCommand",
];

/// The hotkeys of some categories. Both Enter keys are one key in them.
pub fn of_categories(hotkeys: &Hotkeys, categories: &[Category]) -> Vec<Hotkey> {
    let hotkeys = hotkeys.all().iter();
    hotkeys
        .filter(|h| categories.contains(&h.category))
        .map(|h| Hotkey {
            key_sequence: h.key_sequence.clone().normalized(),
            ..h.clone()
        })
        .collect()
}

/// The hotkeys of a window and its splits. Those that do nothing in this
/// app aren't there: another hotkey may be on the same keys.
pub fn of_window(hotkeys: &Hotkeys) -> Vec<Hotkey> {
    let mut found = of_categories(hotkeys, &[Category::Window, Category::Split]);
    found.retain(|hotkey| action_of(hotkey).is_some());
    found
}

/// What a window or split hotkey asks for. `None`: nothing that this app
/// has.
pub fn action_of(hotkey: &Hotkey) -> Option<WindowAction> {
    let arg = || hotkey.arguments.first().cloned();
    match (hotkey.category, hotkey.action.as_str()) {
        (Category::Window, action) => Some(match action {
            "openQuickSwitcher" => WindowAction::OpenQuickSwitcher,
            "openFollowedChannels" => WindowAction::OpenFollowedChannels,
            "openTab" => WindowAction::OpenTab(arg()?),
            "selectTabHistoryBack" => WindowAction::HistoryBack,
            "selectTabHistoryForward" => WindowAction::HistoryForward,
            "toggleLocalR9K" => WindowAction::ToggleLocalR9K,
            "setStreamerMode" => WindowAction::SetStreamerMode(arg()),
            "popup" => WindowAction::Popup(arg()),
            "newTab" => WindowAction::NewTab,
            "setTabVisibility" => WindowAction::SetTabVisibility(arg()),
            "removeTab" => WindowAction::RemoveTab,
            "newSplit" => WindowAction::NewSplit,
            "moveTab" => WindowAction::MoveTab(arg()),
            "openSettings" => WindowAction::OpenSettings,
            "zoom" => WindowAction::Zoom(arg()),
            _ => return None,
        }),
        (Category::Split, "changeMultichannelContext") => {
            Some(WindowAction::ChangeMultichannelContext(arg()))
        }
        (Category::Split, "reloadEmotes") => Some(WindowAction::ReloadEmotes(arg())),
        (Category::Split, "debug") => None,
        (Category::Split, name) => Some(WindowAction::Split(
            name.to_owned(),
            hotkey.arguments.clone(),
        )),
        _ => None,
    }
}

/// What a hotkey of the message box asks for (`SplitInput::addShortcuts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputHotkey {
    /// `sendMessage`; with `keepInput` the text stays in the box.
    Send {
        keep_input: bool,
    },
    OpenEmotes,
    CancelReply,
    /// `selectReplyTarget`: `older` or `newer`.
    SelectReplyTarget {
        older: bool,
    },
    PreviousMessage,
    NextMessage,
    CursorToStart {
        select: bool,
    },
    CursorToEnd {
        select: bool,
    },
    /// `copy` with `splitInput` or `auto`: the box's selected text, or
    /// else the chat's.
    Copy,
    /// `copy` with `split`: the chat's selected text.
    CopyFromChat,
    Paste,
    Clear,
    SelectAll,
    SelectWord,
    Undo,
    Redo,
    /// `incremental-search-history <forward/backward> <loop/noloop>`.
    SearchHistory {
        backwards: bool,
        loop_around: bool,
    },
}

/// What a popup window hotkey asks for in a user card or a reply window
/// (`UserInfoPopup`'s and `ReplyThreadPopup`'s `addShortcuts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupHotkey {
    /// `delete`.
    Close,
    /// `scrollPage` with `up` or `down`.
    ScrollPage {
        up: bool,
    },
    Pin,
    /// `execModeratorAction` with its arguments.
    Moderate(Vec<String>),
}

fn popup_hotkey(hotkey: &Hotkey) -> Option<PopupHotkey> {
    Some(match hotkey.action.as_str() {
        "delete" => PopupHotkey::Close,
        "scrollPage" => PopupHotkey::ScrollPage {
            up: match hotkey.arguments.first()?.as_str() {
                "up" => true,
                "down" => false,
                _ => return None,
            },
        },
        "pin" => PopupHotkey::Pin,
        "execModeratorAction" => PopupHotkey::Moderate(hotkey.arguments.clone()),
        _ => return None,
    })
}

/// The popup window hotkeys these windows have. The others (`reject`,
/// `search`) mean nothing in them, and leave their keys alone.
#[derive(Debug, Default)]
pub struct PopupHotkeys {
    pub user_card: Vec<Hotkey>,
    pub reply_window: Vec<Hotkey>,
}

impl PopupHotkeys {
    pub fn new(hotkeys: &Hotkeys) -> Self {
        let mut user_card = of_categories(hotkeys, &[Category::PopupWindow]);
        user_card.retain(|h| popup_hotkey(h).is_some());
        let mut reply_window = user_card.clone();
        reply_window.retain(|h| h.action != "execModeratorAction");
        Self {
            user_card,
            reply_window,
        }
    }
}

/// What a message box hotkey asks for. `None` for one with a wrong
/// argument.
pub fn input_hotkey(hotkey: &Hotkey) -> Option<InputHotkey> {
    if hotkey.category != Category::SplitInput {
        return None;
    }
    let arg = |n: usize| hotkey.arguments.get(n).map(String::as_str);
    let select = || match arg(0) {
        Some("withSelection") => Some(true),
        Some("withoutSelection") => Some(false),
        _ => None,
    };
    Some(match hotkey.action.as_str() {
        "sendMessage" => InputHotkey::Send {
            keep_input: hotkey.arguments.iter().any(|a| a == "keepInput"),
        },
        "openEmotesPopup" => InputHotkey::OpenEmotes,
        "cancelReply" => InputHotkey::CancelReply,
        "selectReplyTarget" => InputHotkey::SelectReplyTarget {
            older: match arg(0) {
                Some("older") => true,
                Some("newer") => false,
                _ => return None,
            },
        },
        "previousMessage" => InputHotkey::PreviousMessage,
        "nextMessage" => InputHotkey::NextMessage,
        "cursorToStart" => InputHotkey::CursorToStart { select: select()? },
        "cursorToEnd" => InputHotkey::CursorToEnd { select: select()? },
        "copy" if arg(0) == Some("split") => InputHotkey::CopyFromChat,
        "copy" => InputHotkey::Copy,
        "paste" => InputHotkey::Paste,
        "clear" => InputHotkey::Clear,
        "selectAll" => InputHotkey::SelectAll,
        "selectWord" => InputHotkey::SelectWord,
        "undo" => InputHotkey::Undo,
        "redo" => InputHotkey::Redo,
        "incremental-search-history" => InputHotkey::SearchHistory {
            backwards: arg(0) == Some("backward"),
            loop_around: arg(1) == Some("loop"),
        },
        _ => return None,
    })
}

/// The text a `runCommand` hotkey runs as if it was typed, with its
/// variables filled in. `input` is what's in the split's input box.
pub fn command_line(arguments: &[String], env: &CommandEnv, input: &str) -> Option<String> {
    let text = arguments.first()?.replace('\n', " ");
    let words: Vec<_> = text.split(' ').map(str::to_owned).collect();
    let typed = HashMap::from([("input.text".to_owned(), input.to_owned())]);
    let command = Command::new("(hotkey)", &text);
    Some(exec_custom_command(&words, &command, env, &typed))
}

/// A key press, with the key's name as Qt writes it (`A`, `F5`,
/// `Return`, `PgUp`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Press<'a> {
    pub key: &'a str,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// `key` is the sign that Shift made of the key: `|`, not `\\`.
    pub shifted_sign: bool,
}

impl Press<'_> {
    /// Whether a text field uses it: it writes something, or edits.
    fn is_for_text(&self) -> bool {
        let editing = [
            "Space",
            "Backspace",
            "Del",
            "Return",
            "Tab",
            "Left",
            "Right",
            "Up",
            "Down",
            "Home",
            "End",
        ];
        let clipboard = ["A", "C", "V", "X", "Y", "Z", "Ins"];
        if self.alt {
            return false;
        }
        editing.contains(&self.key)
            || if self.ctrl {
                clipboard
                    .iter()
                    .any(|key| self.key.eq_ignore_ascii_case(key))
            } else {
                self.key.chars().count() == 1
            }
    }

    /// The press as a hotkey records it.
    pub fn combo(&self) -> KeyCombo {
        KeyCombo {
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            meta: false,
            key: self.key.to_owned(),
        }
    }
}

/// Whether a key press is `combo`. A sign typed with Shift is meant with
/// and without the Shift written down, as Qt has it: Chatterino saves
/// `Shift+|` or `|`, and zooming in is `Ctrl++`. With the Shift it may
/// also be saved under the key's own name (`Ctrl+Shift+2`).
pub fn combo_matches(combo: &KeyCombo, press: Press) -> bool {
    let key = if same_key(&combo.key, press.key) {
        combo.shift == press.shift || press.shifted_sign && !combo.shift
    } else {
        combo.shift && press.shift && shifted_name(press.key) == Some(combo.key.as_str())
    };
    key && combo.ctrl == press.ctrl && combo.alt == press.alt && !combo.meta
}

/// Follows hotkeys of several key presses in a row (`Ctrl+K, Ctrl+T`), as
/// `QShortcutMap` does.
#[derive(Debug, Default)]
pub struct Sequence {
    /// The hotkeys whose first `at` presses were made.
    begun: Vec<Hotkey>,
    at: usize,
}

/// What a key press is among some hotkeys.
#[derive(Debug, PartialEq)]
pub enum Pressed {
    /// It is these hotkeys, or their last key.
    Hotkeys(Vec<Hotkey>),
    /// It is a part of a longer one. Nothing else gets the key.
    Part,
    Nothing,
}

/// What a key press is in a user card or a reply window.
#[derive(Debug, PartialEq)]
pub enum PressedInPopup {
    Run(PopupHotkey),
    /// Nothing, but it isn't for anyone else either.
    Taken,
    Nothing,
}

impl Sequence {
    /// The next key press. One that goes on with nothing ends what was
    /// begun, and is used up with it.
    pub fn press(&mut self, hotkeys: &[Hotkey], press: Press) -> Pressed {
        let begun = std::mem::take(&mut self.begun);
        let at = std::mem::take(&mut self.at);
        let from = if at == 0 { hotkeys } else { &begun };
        let matching = from.iter().filter(|h| {
            let combo = h.key_sequence.0.get(at);
            combo.is_some_and(|combo| combo_matches(combo, press))
        });
        let (done, longer): (Vec<_>, Vec<_>) =
            matching.partition(|h| h.key_sequence.0.len() == at + 1);
        if !done.is_empty() {
            return Pressed::Hotkeys(done.into_iter().cloned().collect());
        }
        if !longer.is_empty() {
            self.begun = longer.into_iter().cloned().collect();
            self.at = at + 1;
            return Pressed::Part;
        }
        if at > 0 {
            Pressed::Part
        } else {
            Pressed::Nothing
        }
    }

    /// Whether it waits for the next key of a hotkey.
    pub fn has_begun(&self) -> bool {
        self.at > 0
    }

    /// Forgets the keys pressed so far: the next one goes somewhere else.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The next key press in a window, and what it asks for. `None` leaves
    /// it to others. Only zooming and scrolling go on while the key is
    /// `held`.
    pub fn press_in_window(
        &mut self,
        hotkeys: &[Hotkey],
        press: Press,
        held: bool,
    ) -> Option<Vec<WindowAction>> {
        if held {
            let mut actions = Self::default().press_in_window(hotkeys, press, false)?;
            actions.retain(|action| match action {
                WindowAction::Zoom(_) => true,
                WindowAction::Split(name, _) => name == "scrollPage",
                _ => false,
            });
            return Some(actions);
        }
        match self.press(hotkeys, press) {
            Pressed::Hotkeys(found) => {
                let mut actions: Vec<_> = found.iter().filter_map(action_of).collect();
                // Of several hotkeys on the same keys Qt runs none.
                match actions.iter().all(|action| *action == actions[0]) {
                    true => actions.truncate(1),
                    false => actions.clear(),
                }
                Some(actions)
            }
            Pressed::Part => Some(Vec::new()),
            // Where `+` takes Shift, `Ctrl++` is also typed without it.
            Pressed::Nothing if press.key == "=" => {
                let plus = Press { key: "+", ..press };
                let mut actions = Self::default().press_in_window(hotkeys, plus, false)?;
                actions.retain(|action| matches!(action, WindowAction::Zoom(_)));
                (!actions.is_empty()).then_some(actions)
            }
            Pressed::Nothing => None,
        }
    }

    /// The next key press in a user card or a reply window. `typing`: one
    /// of its text fields has the keys.
    pub fn press_in_popup(
        &mut self,
        hotkeys: &[Hotkey],
        press: Press,
        held: bool,
        typing: bool,
    ) -> PressedInPopup {
        // The last key of a hotkey isn't typed.
        if typing && press.is_for_text() && !self.has_begun() {
            return PressedInPopup::Nothing;
        }
        if held {
            return match Self::default().press_in_popup(hotkeys, press, false, typing) {
                PressedInPopup::Run(PopupHotkey::ScrollPage { up }) => {
                    PressedInPopup::Run(PopupHotkey::ScrollPage { up })
                }
                PressedInPopup::Nothing => PressedInPopup::Nothing,
                _ => PressedInPopup::Taken,
            };
        }
        let found = match self.press(hotkeys, press) {
            Pressed::Hotkeys(found) => found,
            Pressed::Part => return PressedInPopup::Taken,
            Pressed::Nothing => return PressedInPopup::Nothing,
        };
        let mut asked = found.iter().filter_map(popup_hotkey);
        let first = asked.next();
        match first {
            // Nobody is timed out by a key that was meant for a text.
            Some(PopupHotkey::Moderate(_)) if typing => PressedInPopup::Taken,
            // Of several hotkeys on the same key Qt runs none.
            Some(first) if asked.all(|other| other == first) => PressedInPopup::Run(first),
            _ => PressedInPopup::Taken,
        }
    }

    /// The next key press in a message box. Shift+Enter without a hotkey
    /// of its own is Enter: it is meant to be one of the defaults, but
    /// `tryAddDefault` drops it, as its name is taken.
    pub fn press_in_box(&mut self, hotkeys: &[Hotkey], press: Press) -> Pressed {
        match self.press(hotkeys, press) {
            Pressed::Nothing if press.shift && press.key == "Return" => {
                let shift = false;
                self.press(hotkeys, Press { shift, ..press })
            }
            pressed => pressed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatterino_settings::hotkeys::KeySequence;

    fn press(key: &str, ctrl: bool, shift: bool) -> Press<'_> {
        Press {
            key,
            ctrl,
            shift,
            ..Press::default()
        }
    }

    /// Issue 229: `Shift+|` was recorded or imported, and never ran.
    #[test]
    fn a_sign_typed_with_shift_matches_with_and_without_it() {
        let is = |saved: &str, press| combo_matches(&KeySequence::parse(saved).0[0], press);
        let pipe = Press {
            shifted_sign: true,
            ..press("|", false, true)
        };
        assert!(is("Shift+|", pipe));
        assert!(is("|", pipe));
        assert!(!is("Ctrl+|", pipe));
        // US and German keyboards type `+` with and without Shift.
        let plus = Press {
            shifted_sign: true,
            ..press("+", true, true)
        };
        assert!(is("Ctrl++", plus));
        assert!(is("Ctrl+Shift++", plus));
        assert!(is("Ctrl++", press("+", true, false)));
        assert!(!is("Ctrl+Shift++", press("+", true, false)));
        // Shift with a key that types no sign is a press of its own.
        assert!(!is("Ctrl+-", press("-", true, true)));
        assert!(!is("Ctrl+T", press("T", true, true)));
    }

    /// The names of the hotkeys that ran after each press.
    fn run(hotkeys: &[Hotkey], presses: &[Press]) -> Vec<Option<Vec<String>>> {
        let mut sequence = Sequence::default();
        let names = |found: Pressed| match found {
            Pressed::Hotkeys(h) => Some(h.into_iter().map(|h| h.name).collect()),
            Pressed::Part => Some(Vec::new()),
            Pressed::Nothing => None,
        };
        presses
            .iter()
            .map(|p| names(sequence.press(hotkeys, *p)))
            .collect()
    }

    #[test]
    fn hotkeys_of_two_presses_run_after_the_second() {
        let hotkey = |keys: &str| Hotkey::new(Category::Window, keys, "newTab", &[], keys);
        let hotkeys = [hotkey("Ctrl+K, Ctrl+T"), hotkey("Ctrl+K, X"), hotkey("F2")];
        let (k, t) = (press("K", true, false), press("T", true, false));
        let x = press("X", false, false);
        let f2 = press("F2", false, false);
        let ran = |name: &str| Some(vec![name.to_owned()]);
        let part = Some(Vec::new());
        assert_eq!(
            run(&hotkeys, &[k, t, k, x, t]),
            [
                part.clone(),
                ran("Ctrl+K, Ctrl+T"),
                part.clone(),
                ran("Ctrl+K, X"),
                None
            ]
        );
        // The wrong second key ends it, and does nothing itself.
        assert_eq!(run(&hotkeys, &[k, f2, f2]), [part.clone(), part, ran("F2")]);
        assert_eq!(run(&hotkeys, &[x, t]), [None, None]);
    }

    /// Everything the Hotkeys page lists for the message box by default
    /// is something the box does.
    #[test]
    fn default_input_hotkeys_are_known() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let hotkeys = of_categories(&Hotkeys::load(&mut settings), &[Category::SplitInput]);
        assert!(hotkeys.iter().all(|h| input_hotkey(h).is_some()));
        let of = |press| match Sequence::default().press_in_box(&hotkeys, press) {
            Pressed::Hotkeys(found) => found.iter().find_map(input_hotkey),
            _ => None,
        };
        let send = |keep_input| Some(InputHotkey::Send { keep_input });
        assert_eq!(of(press("Return", false, false)), send(false));
        assert_eq!(of(press("Return", false, true)), send(false));
        assert_eq!(of(press("Return", true, false)), send(true));
        assert_eq!(of(press("Return", true, true)), send(true));
        assert_eq!(
            of(press("Up", false, false)),
            Some(InputHotkey::PreviousMessage)
        );
        let older = InputHotkey::SelectReplyTarget { older: true };
        assert_eq!(of(press("Up", true, false)), Some(older));
        assert_eq!(of(press("a", false, false)), None);
    }

    #[test]
    fn popup_hotkeys_of_cards_and_reply_windows() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let mut all = Hotkeys::load(&mut settings);
        let mut add = |keys: &str, action: &str, args: &[&str]| {
            let name = format!("{keys} {action}");
            all.append(Hotkey::new(
                Category::PopupWindow,
                keys,
                action,
                args,
                &name,
            ));
        };
        add("Del", "execModeratorAction", &["1"]);
        add("Ctrl+B", "execModeratorAction", &["ban"]);
        add("F6", "pin", &[]);
        add("!", "execModeratorAction", &["1"]);
        add("Shift+!", "execModeratorAction", &["ban"]);
        add("Ctrl+K, B", "execModeratorAction", &["ban"]);
        let hotkeys = PopupHotkeys::new(&all);
        let moderate = |arg: &str| PressedInPopup::Run(PopupHotkey::Moderate(vec![arg.to_owned()]));
        let press_in =
            |list, press, typing| Sequence::default().press_in_popup(list, press, false, typing);
        let (escape, del) = (press("Esc", false, false), press("Del", false, false));
        let ctrl_b = press("B", true, false);
        let card = &hotkeys.user_card;
        // The default Escape is also on "reject", which cards don't have.
        for list in [card, &hotkeys.reply_window] {
            let closed = press_in(list, escape, false);
            assert_eq!(closed, PressedInPopup::Run(PopupHotkey::Close));
        }
        assert_eq!(press_in(card, del, false), moderate("1"));
        assert_eq!(press_in(card, ctrl_b, false), moderate("ban"));
        let in_thread = press_in(&hotkeys.reply_window, ctrl_b, false);
        assert_eq!(in_thread, PressedInPopup::Nothing);
        // Editing a text in the card moderates nobody.
        assert_eq!(press_in(card, del, true), PressedInPopup::Nothing);
        assert_eq!(press_in(card, ctrl_b, true), PressedInPopup::Taken);
        let f6 = press("F6", false, false);
        assert_eq!(
            press_in(card, f6, true),
            PressedInPopup::Run(PopupHotkey::Pin)
        );
        // One key press is either a timeout or a ban, or nothing.
        let sign = Press {
            shifted_sign: true,
            ..press("!", false, true)
        };
        assert_eq!(press_in(card, sign, false), PressedInPopup::Taken);

        // The key after the first one is never typed.
        let (k, b) = (press("K", true, false), press("B", false, false));
        let mut sequence = Sequence::default();
        let mut next = |press, typing| sequence.press_in_popup(card, press, false, typing);
        assert_eq!(next(k, false), PressedInPopup::Taken);
        assert_eq!(next(b, false), moderate("ban"));
        assert_eq!(next(k, false), PressedInPopup::Taken);
        let a = press("A", false, false);
        assert_eq!(next(a, true), PressedInPopup::Taken);
        assert_eq!(next(a, true), PressedInPopup::Nothing);
        assert_eq!(next(b, false), PressedInPopup::Nothing);
        // A held key bans once.
        let held = |press| Sequence::default().press_in_popup(card, press, true, false);
        assert_eq!(held(ctrl_b), PressedInPopup::Taken);
        let down = PressedInPopup::Run(PopupHotkey::ScrollPage { up: false });
        assert_eq!(held(press("PgDown", false, false)), down);
    }

    #[test]
    fn zooming_goes_on_while_the_key_is_held() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let all = Hotkeys::load(&mut settings);
        let hotkeys = of_categories(&all, &[Category::Window, Category::Split]);
        let pressed = |press, held| Sequence::default().press_in_window(&hotkeys, press, held);
        let zoom = |arg: &str| Some(vec![WindowAction::Zoom(Some(arg.to_owned()))]);
        assert_eq!(pressed(press("-", true, false), true), zoom("out"));
        assert_eq!(pressed(press("=", true, false), false), zoom("in"));
        let new_tab = press("T", true, true);
        assert_eq!(pressed(new_tab, false), Some(vec![WindowAction::NewTab]));
        assert_eq!(pressed(new_tab, true), Some(Vec::new()));
        assert_eq!(pressed(press("=", false, false), false), None);
    }

    #[test]
    fn two_hotkeys_on_the_same_keys_run_neither() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let mut all = Hotkeys::load(&mut settings);
        let categories = [Category::Window, Category::Split];
        // No two defaults are.
        let defaults = of_categories(&all, &categories);
        for hotkey in defaults.iter().filter(|h| action_of(h).is_some()) {
            let combo = &hotkey.key_sequence.0[0];
            let press = Press {
                key: &combo.key,
                ctrl: combo.ctrl,
                alt: combo.alt,
                shift: combo.shift,
                shifted_sign: false,
            };
            let found = Sequence::default().press_in_window(&defaults, press, false);
            assert_eq!(found.unwrap().len(), 1, "{}", hotkey.name);
        }

        let ctrl_w = press("W", true, false);
        let pressed = |all: &Hotkeys| {
            let hotkeys = of_categories(all, &categories);
            Sequence::default().press_in_window(&hotkeys, ctrl_w, false)
        };
        assert_eq!(pressed(&all).unwrap().len(), 1);
        all.append(Hotkey::new(
            Category::Window,
            "Ctrl+W",
            "removeTab",
            &[],
            "tab",
        ));
        assert_eq!(pressed(&all), Some(Vec::new()));
    }

    /// Ctrl+G is "Reopen closed split" and F10 "Show debug popup", unless
    /// the user has changed them.
    #[test]
    fn a_hotkey_that_does_nothing_leaves_its_keys_to_others() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let mut all = Hotkeys::load(&mut settings);
        let run = |keys: &str| {
            let args = ["/me hi"];
            Hotkey::new(Category::Split, keys, "runCommand", &args, keys)
        };
        for keys in ["Ctrl+G", "F10", "Ctrl+G, X"] {
            all.append(run(keys));
        }
        let hotkeys = of_window(&all);
        let said = WindowAction::Split("runCommand".to_owned(), vec!["/me hi".to_owned()]);
        for key in [press("G", true, false), press("F10", false, false)] {
            let found = Sequence::default().press_in_window(&hotkeys, key, false);
            assert_eq!(found, Some(vec![said.clone()]), "{key:?}");
        }
        // Nobody else's keys are taken.
        let quit = Hotkey::new(Category::Window, "Ctrl+Q", "quit", &[], "quit");
        all.append(quit);
        let ctrl_q = press("Q", true, false);
        let found = Sequence::default().press_in_window(&of_window(&all), ctrl_q, false);
        assert_eq!(found, None);
    }

    #[test]
    fn a_key_with_shift_goes_by_two_names() {
        let is = |saved: &str, press| combo_matches(&KeySequence::parse(saved).0[0], press);
        let at = Press {
            shifted_sign: true,
            ..press("@", true, true)
        };
        let two = press("2", true, true);
        for saved in ["Ctrl+Shift+2", "Ctrl+Shift+@"] {
            assert!(is(saved, at));
            assert!(is(saved, two));
        }
        assert!(is("Ctrl+@", at));
        assert!(!is("Ctrl+2", at));
        assert!(!is("Ctrl+@", press("2", true, false)));
        // Letters have two cases outside of English too.
        assert!(is("Ctrl+\u{d6}", press("\u{f6}", true, false)));
        assert!(!is("Ctrl+\u{d6}", press("\u{f6}", true, true)));
        assert!(is("Ctrl+\u{df}", press("\u{df}", true, false)));
    }

    #[test]
    fn both_enter_keys_are_one() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let mut all = Hotkeys::load(&mut settings);
        all.append(Hotkey::new(
            Category::Window,
            "Alt+Enter",
            "newTab",
            &[],
            "keypad",
        ));
        let hotkeys = of_categories(&all, &[Category::Window]);
        let enter = Press {
            alt: true,
            ..press("Return", false, false)
        };
        let found = Sequence::default().press_in_window(&hotkeys, enter, false);
        assert_eq!(found, Some(vec![WindowAction::NewTab]));
    }

    #[test]
    fn a_command_hotkey_types_its_line() {
        let env = CommandEnv {
            channel_name: "forsen".to_owned(),
            ..CommandEnv::default()
        };
        let line = |text: &str| command_line(&[text.to_owned()], &env, "typed so far");
        assert_eq!(
            line("/shoutout\n{channel.name}").as_deref(),
            Some("/shoutout forsen")
        );
        assert_eq!(
            line("say {input.text}!").as_deref(),
            Some("say typed so far!")
        );
        assert_eq!(command_line(&[], &env, ""), None);
    }

    #[test]
    fn default_hotkeys_become_actions() {
        let mut settings = chatterino_settings::Settings::in_memory();
        let loaded = Hotkeys::load(&mut settings);
        let hotkeys = of_categories(&loaded, &[Category::Window, Category::Split]);
        let pressed = |press| match Sequence::default().press(&hotkeys, press) {
            Pressed::Hotkeys(found) => found.iter().filter_map(action_of).collect(),
            _ => Vec::new(),
        };
        assert_eq!(pressed(press("t", true, true)), [WindowAction::NewTab]);
        assert_eq!(
            pressed(press("1", true, false)),
            [WindowAction::OpenTab("0".to_owned())]
        );
        assert_eq!(
            pressed(press("PgUp", false, false)),
            [WindowAction::Split(
                "scrollPage".to_owned(),
                vec!["up".to_owned()]
            )]
        );
        assert_eq!(
            pressed(press("F5", false, false)),
            [WindowAction::ReloadEmotes(None)]
        );
        assert!(pressed(press("t", false, false)).is_empty());
    }
}

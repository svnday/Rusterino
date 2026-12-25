//! The chat input: text with a cursor, selection, clipboard and input
//! method support. It wraps and grows with what is typed, like
//! `ResizingTextEdit`. Enter emits [`Submit`].
//!
//! GPUI has no text field; this follows the shape its `EntityInputHandler`
//! asks for. The editing itself is in [`crate::edit`].

use std::ops::Range;
use std::rc::Rc;

use chatterino_session::hotkeys::{InputHotkey, Pressed, Sequence, input_hotkey};
use chatterino_settings::hotkeys::Hotkey;
use gpui::{
    Action, App, AvailableSpace, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element,
    ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, GlobalElementId, InspectorElementId, KeyBinding, KeyDownEvent, Keystroke, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Rgba, SharedString,
    TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, div, fill, point,
    prelude::*, px, relative, size,
};

use crate::edit::Editor;
use crate::pressed_key::PressedKey;

actions!(
    chat_input,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Home,
        End,
        SelectHome,
        SelectEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Send,
        Cancel,
        CompleteNext,
        CompletePrevious,
        HistoryPrevious,
        HistoryNext,
    ]
);

const KEY_CONTEXT: &str = "ChatInput";

/// A split's or reply thread's message box: its hotkeys come from the
/// settings ([`ChatInput::hotkeys`]).
const MESSAGE_BOX_CONTEXT: &str = "ChatInput MessageBox";

/// Every input but the message boxes.
const FIELD_CONTEXT: &str = "ChatInput && !MessageBox";

/// What a [`ChatInput::masked`] input draws for each character.
const MASK: char = '•';

const CURSOR_WIDTH: Pixels = px(1.5);

/// The keys that edit the text, the same in every input. Bindings come
/// before all key listeners, and a message box's hotkeys come before
/// these: it looks them up itself.
fn editing_keys() -> Vec<KeyBinding> {
    let context = Some(FIELD_CONTEXT);
    vec![
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, context),
        KeyBinding::new("ctrl-delete", DeleteWordRight, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("ctrl-left", WordLeft, context),
        KeyBinding::new("ctrl-right", WordRight, context),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, context),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("shift-home", SelectHome, context),
        KeyBinding::new("shift-end", SelectEnd, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("ctrl-x", Cut, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("escape", Cancel, context),
        KeyBinding::new("tab", CompleteNext, context),
        KeyBinding::new("shift-tab", CompletePrevious, context),
    ]
}

thread_local! {
    static EDITING_KEYS: Vec<KeyBinding> = editing_keys();
}

/// The action of an editing key.
fn editing_action(key: &Keystroke) -> Option<Box<dyn Action>> {
    EDITING_KEYS.with(|keys| {
        let key = std::slice::from_ref(key);
        let mut keys = keys.iter();
        let binding = keys.find(|binding| binding.match_keystrokes(key) == Some(false))?;
        Some(binding.action().boxed_clone())
    })
}

/// The input's keys. Call once, when the app starts.
pub fn bind_keys(cx: &mut App) {
    let context = Some(FIELD_CONTEXT);
    cx.bind_keys(editing_keys());
    // A message box has hotkeys for these.
    cx.bind_keys([
        KeyBinding::new("enter", Send, context),
        KeyBinding::new("up", HistoryPrevious, context),
        KeyBinding::new("down", HistoryNext, context),
    ]);
}

/// Enter was pressed; the text that was typed.
pub struct Submit(pub String);

/// Escape was pressed.
pub struct Cancelled;

/// A key the input leaves to its owner, or a change it reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// Send the text and leave it in the box (`sendMessage keepInput`).
    SendAndKeep,
    /// Tab (`true`) or Shift+Tab.
    Complete(bool),
    /// Up (`true`) or Down.
    History(bool),
    /// The user changed the text or moved the cursor.
    Edited,
    EmotePicker,
    CancelReply,
    /// Enter while [`ChatInput::enter_accepts`] is set.
    Accept,
    /// Ctrl+C with no text selected in the input.
    Copy,
    /// Reply to an older (`true`) or newer message.
    ReplyTarget(bool),
}

/// The input's colors.
#[derive(Clone, Copy)]
pub struct InputColors {
    pub text: Rgba,
    pub selection: Rgba,
    pub cursor: Rgba,
}

pub struct ChatInput {
    editor: Editor,
    focus: FocusHandle,
    pub colors: InputColors,
    /// A password field: every character is drawn as a bullet, and the
    /// text can't be copied or cut (`QLineEdit::Password`).
    pub masked: bool,
    /// The text as last drawn, and where, for clicks and input methods:
    /// with more rows than fit, `bounds` goes past the box.
    line: Option<WrappedLine>,
    bounds: Option<Bounds<Pixels>>,
    line_height: Pixels,
    /// How far text taller than the box is scrolled up.
    scroll: Pixels,
    /// The mouse is held down, selecting.
    selecting: bool,
    /// Enter emits [`InputEvent::Accept`] and leaves the text alone:
    /// set while the owner shows a list Enter picks from.
    pub enter_accepts: bool,
    /// The message box hotkeys from the settings; `None` for other text
    /// fields, whose keys are fixed.
    pub hotkeys: Option<Rc<[Hotkey]>>,
    sequence: Sequence,
    /// A reply window's message box: always the same reply, and Escape is
    /// the window's.
    in_thread: bool,
    /// Escape is the window's, not a [`Cancelled`].
    pub passes_escape: bool,
    /// `messageOverflow`: text past this many characters is drawn in
    /// the color (Highlight), or can't be typed (Prevent).
    pub limit: Option<(usize, Rgba)>,
    pub prevent_overflow: bool,
    /// The text was replaced from outside: input methods need the new
    /// cursor position at the next draw.
    moved: bool,
}

impl EventEmitter<Submit> for ChatInput {}
impl EventEmitter<Cancelled> for ChatInput {}
impl EventEmitter<InputEvent> for ChatInput {}

impl Focusable for ChatInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChatInput {
    pub fn new(colors: InputColors, cx: &mut Context<Self>) -> Self {
        Self {
            editor: Editor::default(),
            focus: cx.focus_handle(),
            colors,
            masked: false,
            line: None,
            enter_accepts: false,
            hotkeys: None,
            sequence: Sequence::default(),
            in_thread: false,
            passes_escape: false,
            limit: None,
            prevent_overflow: false,
            moved: false,
            bounds: None,
            line_height: px(0.0),
            scroll: px(0.0),
            selecting: false,
        }
    }

    /// A split's or reply thread's box, with the message box hotkeys.
    pub fn message_box(colors: InputColors, hotkeys: Rc<[Hotkey]>, cx: &mut Context<Self>) -> Self {
        Self {
            hotkeys: Some(hotkeys),
            ..Self::new(colors, cx)
        }
    }

    /// A reply window's message box.
    pub fn thread_box(colors: InputColors, hotkeys: Rc<[Hotkey]>, cx: &mut Context<Self>) -> Self {
        Self {
            in_thread: true,
            ..Self::message_box(colors, hotkeys, cx)
        }
    }

    pub fn text(&self) -> &str {
        self.editor.text()
    }

    /// Replaces the text; the cursor goes to its end.
    pub fn set_text(&mut self, text: &str) {
        self.editor.set(text, usize::MAX);
    }

    /// The cursor as a count of characters.
    pub fn cursor_chars(&self) -> usize {
        self.editor.cursor_chars()
    }

    /// Replaces the text and puts the cursor after `cursor_chars`
    /// characters, without that counting as an edit by the user.
    pub fn set_text_and_cursor(&mut self, text: &str, cursor_chars: usize, cx: &mut Context<Self>) {
        self.editor.set(text, cursor_chars);
        self.moved = true;
        cx.notify();
    }

    /// Selects nothing; the cursor stays where it is.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if !self.editor.selection().is_empty() {
            self.editor.move_to(self.editor.cursor(), false);
            cx.notify();
        }
    }

    /// The text as it is drawn: bullets when [`Self::masked`].
    fn display_text(&self) -> String {
        let text = self.editor.text();
        if self.masked {
            MASK.to_string().repeat(text.chars().count())
        } else {
            text.to_owned()
        }
    }

    /// A byte offset in the text as an offset in [`Self::display_text`].
    fn text_to_display(&self, offset: usize) -> usize {
        if self.masked {
            masked_offset(self.editor.text(), offset)
        } else {
            offset
        }
    }

    /// An offset in [`Self::display_text`] as a byte offset in the text.
    fn display_to_text(&self, offset: usize) -> usize {
        if self.masked {
            unmasked_offset(self.editor.text(), offset)
        } else {
            offset
        }
    }

    /// After anything that changes the text or the selection.
    /// Passes a key on to the owner, unless an input method is composing.
    fn key(&mut self, event: InputEvent, cx: &mut Context<Self>) {
        if self.editor.marked().is_none() {
            cx.emit(event);
        }
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Editor),
    ) {
        edit(&mut self.editor);
        // `shouldPreventInput`: text past the limit is cut off and the
        // cursor moves to the end.
        if let Some((max, _)) = self.limit
            && self.prevent_overflow
            && self.editor.marked().is_none()
            && self.editor.text().chars().count() > max
        {
            let text: String = self.editor.text().chars().take(max).collect();
            self.editor.set(&text, max);
        }
        self.changed(window, cx);
        cx.emit(InputEvent::Edited);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.masked {
            return;
        }
        let selected = self.editor.selected_text();
        if selected.is_empty() {
            // Nothing selected here: the owner may have something.
            cx.emit(InputEvent::Copy);
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.masked {
            return;
        }
        let selected = self.editor.selected_text();
        if !selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
            self.edit(window, cx, |e| {
                e.replace(None, "");
            });
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.edit(window, cx, |e| {
                e.replace(None, &text);
            });
        }
    }

    fn send(&mut self, _: &Send, window: &mut Window, cx: &mut Context<Self>) {
        // The owner's completion popup takes Enter while it is open.
        if self.enter_accepts {
            self.key(InputEvent::Accept, cx);
            return;
        }
        let text = self.editor.take();
        self.changed(window, cx);
        cx.emit(Submit(text));
    }

    /// A key of a message box: a hotkey, or one that edits.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hotkeys) = self.hotkeys.clone() else {
            return;
        };
        let key = event.keystroke.key.as_str();
        // The list sees the keys first, and hotkeys wait until it closes
        // (`SplitInput::eventFilter`).
        if self.enter_accepts {
            self.sequence.reset();
            match key {
                "enter" => self.key(InputEvent::Accept, cx),
                // Shift+Tab is another key for Qt.
                "tab" if !event.keystroke.modifiers.shift => self.key(InputEvent::Accept, cx),
                "up" | "down" => self.key(InputEvent::History(key == "up"), cx),
                "escape" => cx.emit(Cancelled),
                _ => return self.editing_key(event, window, cx),
            }
            cx.stop_propagation();
            return;
        }
        let pressed = PressedKey::in_window(event, window, true)
            .map(|key| self.sequence.press_in_box(&hotkeys, key.press()));
        match pressed {
            Some(Pressed::Hotkeys(found)) => {
                let asked: Vec<InputHotkey> = found.iter().filter_map(input_hotkey).collect();
                match asked.iter().find(|hotkey| self.has_use_for(hotkey)) {
                    Some(hotkey) => self.run_hotkey(*hotkey, event.is_held, window, cx),
                    None if asked.is_empty() => {}
                    None => return self.editing_key(event, window, cx),
                }
            }
            Some(Pressed::Part) => {}
            Some(Pressed::Nothing) | None => return self.editing_key(event, window, cx),
        }
        cx.stop_propagation();
    }

    /// Whether no hotkey of the window's may take the next key: it ends or
    /// goes on with one of the box's, or is for the completion list
    /// (`SplitInput::eventFilter`).
    pub fn wants_next_key(&self) -> bool {
        self.sequence.has_begun() || self.enter_accepts
    }

    fn has_use_for(&self, hotkey: &InputHotkey) -> bool {
        let about_replies = matches!(
            hotkey,
            InputHotkey::CancelReply | InputHotkey::SelectReplyTarget { .. }
        );
        !(self.in_thread && about_replies)
    }

    /// The keys of a message box that no hotkey is on.
    fn editing_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if self.in_thread && key == "escape" {
            return;
        }
        match editing_action(&event.keystroke) {
            Some(action) => window.dispatch_action(action, cx),
            // Without a hotkey, Enter types nothing.
            None if key == "enter" => {}
            None => return,
        }
        cx.stop_propagation();
    }

    fn run_hotkey(
        &mut self,
        hotkey: InputHotkey,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match hotkey {
            InputHotkey::Send { keep_input: false } => self.send(&Send, window, cx),
            // Holding the key would send the text over and over.
            InputHotkey::Send { keep_input: true } if held => {}
            InputHotkey::Send { keep_input: true } => self.key(InputEvent::SendAndKeep, cx),
            InputHotkey::OpenEmotes => self.key(InputEvent::EmotePicker, cx),
            InputHotkey::CancelReply => self.key(InputEvent::CancelReply, cx),
            InputHotkey::SelectReplyTarget { older } => {
                self.key(InputEvent::ReplyTarget(older), cx);
            }
            InputHotkey::PreviousMessage => self.key(InputEvent::History(true), cx),
            InputHotkey::NextMessage => self.key(InputEvent::History(false), cx),
            InputHotkey::CursorToStart { select } => {
                self.edit(window, cx, |e| e.move_to(0, select));
            }
            InputHotkey::CursorToEnd { select } => {
                self.edit(window, cx, |e| e.move_to(usize::MAX, select));
            }
            InputHotkey::Copy => self.copy(&Copy, window, cx),
            InputHotkey::CopyFromChat => self.key(InputEvent::Copy, cx),
            // As the action, for the image uploader's sake.
            InputHotkey::Paste => window.dispatch_action(Box::new(Paste), cx),
            InputHotkey::Clear => self.edit(window, cx, |e| e.set("", 0)),
            InputHotkey::SelectAll => self.edit(window, cx, Editor::select_all),
            InputHotkey::SelectWord => {
                self.edit(window, cx, |e| e.select_word(e.cursor()));
            }
            // This box has none of these.
            InputHotkey::Undo | InputHotkey::Redo | InputHotkey::SearchHistory { .. } => {}
        }
    }

    /// The text offset under a point in the window.
    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(line)) = (self.bounds, &self.line) else {
            return 0;
        };
        if self.editor.text().is_empty() {
            return 0;
        }
        // Below the last row counts as the last row.
        let mut position = position - bounds.origin;
        let last_row = line.size(self.line_height).height - self.line_height / 2.0;
        position.y = position.y.clamp(px(0.0), last_row.max(px(0.0)));
        match line.closest_index_for_position(position, self.line_height) {
            Ok(index) | Err(index) => self.display_to_text(index),
        }
    }

    /// Where in the last drawn text `index` is, from its top left.
    fn position_of(&self, index: usize) -> Option<Point<Pixels>> {
        let line = self.line.as_ref()?;
        let index = self.text_to_display(index);
        line.position_for_index(index.min(line.len()), self.line_height)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        // The mouse can move a little before the button comes up again:
        // what a double or triple click selects stays.
        self.selecting = event.click_count < 2;
        let offset = self.offset_at(event.position);
        match event.click_count {
            0 | 1 => self.edit(window, cx, |e| e.move_to(offset, event.modifiers.shift)),
            // A hidden text doesn't show where its words are.
            2 if !self.masked => self.edit(window, cx, |e| e.select_word(offset)),
            _ => self.edit(window, cx, Editor::select_all),
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            let offset = self.offset_at(event.position);
            self.edit(window, cx, |e| e.move_to(offset, true));
        }
    }
}

impl EntityInputHandler for ChatInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.editor.range_from_utf16(&range_utf16);
        *actual_range = Some(self.editor.range_to_utf16(&range));
        Some(self.editor.text()[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.editor.selection();
        Some(UTF16Selection {
            range: self.editor.range_to_utf16(&selection),
            reversed: self.editor.cursor() == selection.start && !selection.is_empty(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.editor
            .marked()
            .map(|range| self.editor.range_to_utf16(&range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.editor.unmark();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|range| self.editor.range_from_utf16(&range));
        self.edit(window, cx, |e| {
            e.replace(range, text);
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|range| self.editor.range_from_utf16(&range));
        // The selection is a UTF-16 range within the new text.
        let selected = new_selected_range_utf16.map(|range| {
            let bytes = |units: usize| {
                let mut seen = 0;
                for (i, c) in new_text.char_indices() {
                    if seen >= units {
                        return i;
                    }
                    seen += c.len_utf16();
                }
                new_text.len()
            };
            bytes(range.start)..bytes(range.end)
        });
        self.edit(window, cx, |e| {
            e.replace_and_mark(range, new_text, selected)
        });
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // This is asked right after an edit, before the new text is
        // drawn: the last drawn text is close enough to place an input
        // method's window.
        let range = self.editor.range_from_utf16(&range_utf16);
        let start = self.position_of(range.start)?;
        let end = self.position_of(range.end)?;
        // A range over several rows: its first row.
        let right = if end.y == start.y {
            end.x
        } else {
            bounds.size.width
        };
        Some(Bounds::from_corners(
            bounds.origin + start,
            bounds.origin + point(right, start.y + self.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.bounds?.contains(&point).then_some(())?;
        Some(self.editor.to_utf16(self.offset_at(point)))
    }
}

impl Render for ChatInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.moved) {
            window.invalidate_character_coordinates();
        }
        // The next key of a hotkey isn't typed here any more.
        if !(self.focus.is_focused(window) && window.is_window_active()) {
            self.sequence.reset();
        }
        fn on<A: gpui::Action>(
            cx: &mut Context<ChatInput>,
            edit: fn(&mut Editor),
        ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
            cx.listener(move |this, _: &A, window, cx| this.edit(window, cx, edit))
        }
        div()
            .w_full()
            // Passes the height a full box has left on to the text.
            .flex()
            .key_context(if self.hotkeys.is_some() {
                MESSAGE_BOX_CONTEXT
            } else {
                KEY_CONTEXT
            })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .cursor(CursorStyle::IBeam)
            .on_action(on::<Backspace>(cx, Editor::backspace))
            .on_action(on::<Delete>(cx, Editor::delete))
            .on_action(on::<DeleteWordLeft>(cx, Editor::delete_word_left))
            .on_action(on::<DeleteWordRight>(cx, Editor::delete_word_right))
            .on_action(on::<Left>(cx, |e| e.left(false)))
            .on_action(on::<Right>(cx, |e| e.right(false)))
            .on_action(on::<SelectLeft>(cx, |e| e.left(true)))
            .on_action(on::<SelectRight>(cx, |e| e.right(true)))
            .on_action(on::<WordLeft>(cx, |e| e.word_left(false)))
            .on_action(on::<WordRight>(cx, |e| e.word_right(false)))
            .on_action(on::<SelectWordLeft>(cx, |e| e.word_left(true)))
            .on_action(on::<SelectWordRight>(cx, |e| e.word_right(true)))
            .on_action(on::<Home>(cx, |e| e.move_to(0, false)))
            .on_action(on::<End>(cx, |e| e.move_to(usize::MAX, false)))
            .on_action(on::<SelectHome>(cx, |e| e.move_to(0, true)))
            .on_action(on::<SelectEnd>(cx, |e| e.move_to(usize::MAX, true)))
            .on_action(on::<SelectAll>(cx, Editor::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(|this, _: &Cancel, _, cx| {
                if this.passes_escape {
                    cx.propagate();
                } else {
                    cx.emit(Cancelled);
                }
            }))
            .on_action(cx.listener(|this, _: &CompleteNext, _, cx| {
                this.key(InputEvent::Complete(true), cx);
            }))
            .on_action(cx.listener(|this, _: &CompletePrevious, _, cx| {
                this.key(InputEvent::Complete(false), cx);
            }))
            .on_action(cx.listener(|this, _: &HistoryPrevious, _, cx| {
                this.key(InputEvent::History(true), cx);
            }))
            .on_action(cx.listener(|this, _: &HistoryNext, _, cx| {
                this.key(InputEvent::History(false), cx);
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .child(Line { input: cx.entity() })
    }
}

/// Byte `offset` in `text` as an offset in its bullets.
fn masked_offset(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].chars().count() * MASK.len_utf8()
}

/// An offset in the bullets for `text` as a byte offset in `text`.
fn unmasked_offset(text: &str, offset: usize) -> usize {
    text.char_indices()
        .nth(offset / MASK.len_utf8())
        .map_or(text.len(), |(i, _)| i)
}

/// Draws the input's text, selection and cursor, and tells the window
/// where typed text goes.
struct Line {
    input: Entity<ChatInput>,
}

/// How far to scroll text of the height `text` in a box of the height
/// `visible`, from `scroll`, so that the cursor's row (at `row`) is in
/// view.
fn scroll_to_row(
    scroll: Pixels,
    row: Pixels,
    line_height: Pixels,
    text: Pixels,
    visible: Pixels,
) -> Pixels {
    let scroll = scroll.max(row + line_height - visible).min(row);
    scroll.min(text - visible).max(px(0.0))
}

/// The rows a selection covers, as rectangles from the text's top left.
fn selection_rows(
    start: Point<Pixels>,
    end: Point<Pixels>,
    width: Pixels,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    if start.y == end.y {
        return vec![Bounds::from_corners(
            start,
            point(end.x, end.y + line_height),
        )];
    }
    let mut rows = vec![Bounds::from_corners(
        start,
        point(width, start.y + line_height),
    )];
    if end.y > start.y + line_height {
        rows.push(Bounds::from_corners(
            point(px(0.0), start.y + line_height),
            point(width, end.y),
        ));
    }
    rows.push(Bounds::from_corners(
        point(px(0.0), end.y),
        point(end.x, end.y + line_height),
    ));
    rows
}

impl Element for Line {
    type RequestLayoutState = ();
    type PrepaintState = Option<WrappedLine>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        // As tall as the text is when wrapped at the width on offer.
        let text = SharedString::from(self.input.read(cx).display_text());
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let run = TextRun {
            len: text.len(),
            font: text_style.font(),
            color: text_style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let mut style = gpui::Style::default();
        style.size.width = relative(1.0).into();
        let layout = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
            let height = window
                .text_system()
                .shape_text(
                    text.clone(),
                    font_size,
                    std::slice::from_ref(&run),
                    width,
                    None,
                )
                .ok()
                .and_then(|lines| lines.first().map(|line| line.size(line_height).height))
                .unwrap_or(line_height);
            size(width.unwrap_or(px(0.0)), height.max(line_height))
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<WrappedLine> {
        let input = self.input.read(cx);
        let text = SharedString::from(input.display_text());
        let style = window.text_style();
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color: input.colors.text.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // Text an input method is composing is underlined.
        let marked = input
            .editor
            .marked()
            .map(|range| input.text_to_display(range.start)..input.text_to_display(range.end));
        // Past `limit` the text has the overflow color.
        let overflow = input
            .limit
            .filter(|_| !input.prevent_overflow && !input.masked)
            .and_then(|(max, color)| {
                let at = text.char_indices().nth(max)?.0;
                Some((at, color))
            });
        let mut cuts = vec![0, text.len()];
        cuts.extend(marked.iter().flat_map(|m| [m.start, m.end]));
        cuts.extend(overflow.map(|(at, _)| at));
        cuts.sort_unstable();
        cuts.dedup();
        let runs: Vec<TextRun> = cuts
            .windows(2)
            .filter(|w| w[0] < w[1])
            .map(|w| {
                let underlined = marked
                    .as_ref()
                    .is_some_and(|m| m.start <= w[0] && w[1] <= m.end);
                let color = match overflow {
                    Some((at, color)) if w[0] >= at => color.into(),
                    _ => run.color,
                };
                TextRun {
                    len: w[1] - w[0],
                    color,
                    underline: underlined.then(|| UnderlineStyle {
                        color: Some(color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                }
            })
            .collect();
        let runs = if runs.is_empty() { vec![run] } else { runs };
        let font_size = style.font_size.to_pixels(window.rem_size());
        // The text has no line breaks, so it is one wrapped line.
        window
            .text_system()
            .shape_text(text, font_size, &runs, Some(bounds.size.width), None)
            .ok()?
            .into_iter()
            .next()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        line: &mut Option<WrappedLine>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let line_height = window.line_height();
        let line = line.take();
        let input = self.input.read(cx);
        let position = |index: usize| {
            line.as_ref()
                .and_then(|line| line.position_for_index(index.min(line.len()), line_height))
                .unwrap_or_default()
        };
        let text_height = line
            .as_ref()
            .map_or(line_height, |line| line.size(line_height).height)
            .max(line_height);
        let cursor = input.text_to_display(input.editor.cursor());
        let scroll = scroll_to_row(
            input.scroll,
            position(cursor).y,
            line_height,
            text_height,
            bounds.size.height,
        );
        // The rows out of view are cut off; the cursor may stand past the
        // end of a row.
        let mask = (text_height > bounds.size.height).then(|| ContentMask {
            bounds: Bounds::new(bounds.origin, bounds.size + size(CURSOR_WIDTH, px(0.0))),
        });
        let bounds = Bounds::new(
            bounds.origin - point(px(0.0), scroll),
            size(bounds.size.width, text_height),
        );
        let focus = input.focus.clone();
        let colors = input.colors;
        let selection = input.editor.selection();
        let selection =
            input.text_to_display(selection.start)..input.text_to_display(selection.end);
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        window.with_content_mask(mask, |window| {
            if !selection.is_empty() {
                let rows = selection_rows(
                    position(selection.start),
                    position(selection.end),
                    bounds.size.width,
                    line_height,
                );
                for row in rows {
                    window.paint_quad(fill(
                        Bounds::new(bounds.origin + row.origin, row.size),
                        colors.selection,
                    ));
                }
            }
            if let Some(line) = &line {
                let _ = line.paint(
                    bounds.origin,
                    line_height,
                    gpui::TextAlign::Left,
                    Some(bounds),
                    window,
                    cx,
                );
            }
            if focus.is_focused(window) {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + position(cursor),
                        size(CURSOR_WIDTH, line_height),
                    ),
                    colors.cursor,
                ));
            }
        });
        self.input.update(cx, |input, _| {
            input.scroll = scroll;
            input.line = line;
            input.bounds = Some(bounds);
            input.line_height = line_height;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masked_offsets_map_both_ways() {
        let text = "aé€b";
        // a=1 byte, é=2, €=3, b=1; each bullet is 3 bytes.
        assert_eq!(masked_offset(text, 0), 0);
        assert_eq!(masked_offset(text, 1), 3);
        assert_eq!(masked_offset(text, 3), 6);
        assert_eq!(masked_offset(text, 6), 9);
        assert_eq!(masked_offset(text, 7), 12);
        for offset in [0, 1, 3, 6, 7] {
            assert_eq!(unmasked_offset(text, masked_offset(text, offset)), offset);
        }
        assert_eq!(unmasked_offset(text, 100), text.len());
    }

    #[test]
    fn tall_text_scrolls_to_the_cursor() {
        // Rows of 10 px in a box of 35.
        let to = |scroll: f32, row: f32, text: f32| {
            f32::from(scroll_to_row(
                px(scroll),
                px(row),
                px(10.0),
                px(text),
                px(35.0),
            ))
        };
        // Text that fits stays where it is.
        assert_eq!(to(0.0, 20.0, 30.0), 0.0);
        // Typing at the end shows the last rows.
        assert_eq!(to(0.0, 90.0, 100.0), 65.0);
        // Home shows the first one, and a row in view moves nothing.
        assert_eq!(to(65.0, 0.0, 100.0), 0.0);
        assert_eq!(to(65.0, 70.0, 100.0), 65.0);
        assert_eq!(to(65.0, 50.0, 100.0), 50.0);
        // Deleted text pulls the rest down, up to all of it.
        assert_eq!(to(65.0, 40.0, 50.0), 15.0);
        assert_eq!(to(65.0, 0.0, 10.0), 0.0);
    }

    #[test]
    fn a_selection_over_rows_covers_each_row() {
        let lh = px(10.0);
        let width = px(100.0);
        // One row.
        let rows = selection_rows(point(px(5.0), px(0.0)), point(px(40.0), px(0.0)), width, lh);
        assert_eq!(
            rows,
            [Bounds::new(point(px(5.0), px(0.0)), size(px(35.0), lh))]
        );
        // Three rows: to the right edge, a full row, from the left edge.
        let rows = selection_rows(
            point(px(60.0), px(0.0)),
            point(px(20.0), px(20.0)),
            width,
            lh,
        );
        assert_eq!(
            rows,
            [
                Bounds::new(point(px(60.0), px(0.0)), size(px(40.0), lh)),
                Bounds::new(point(px(0.0), px(10.0)), size(width, lh)),
                Bounds::new(point(px(0.0), px(20.0)), size(px(20.0), lh)),
            ]
        );
        // Two rows have no full row between them.
        let rows = selection_rows(
            point(px(60.0), px(0.0)),
            point(px(20.0), px(10.0)),
            width,
            lh,
        );
        assert_eq!(rows.len(), 2);
    }
}

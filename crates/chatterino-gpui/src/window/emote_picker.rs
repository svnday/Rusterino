//! The emote picker, opened with Ctrl+E or the button next to the input
//! (`widgets/dialogs/EmotePopup.cpp`); what each tab holds is in
//! `chatterino_core::emote_popup`. A click inserts an emote, Ctrl+click
//! adds or removes a favourite, Ctrl+Shift+click does both, a right click
//! offers the favourite entry and Escape closes it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use chatterino_core::emote_popup::{self, Row, Tab};
use chatterino_core::layout::SplitId;
use chatterino_core::platform;
use chatterino_providers::Emote;
use chatterino_settings::{SaveResult, keys};
use gpui::{
    AnyElement, App, Bounds, Context, Entity, Focusable, ListAlignment, ListState, MouseButton,
    Pixels, SharedString, Subscription, Window, canvas, div, list, prelude::*, px,
};

use super::ChatWindow;
use crate::images::Lookup;
use crate::input::{Cancelled, ChatInput, InputEvent, Submit};
use crate::message::{theme_color, tooltip};

/// The picker's size, where the split has the room.
const WIDTH: f32 = 300.0;
const HEIGHT: f32 = 420.0;
/// The room around it.
const MARGIN: f32 = 4.0;
/// The least height with that room: for the title, the search field, the
/// tabs and a few rows of emotes.
const MIN_ROOM: f32 = 200.0 + 2.0 * MARGIN;
/// The room a line of emotes has: the width less the padding.
const LINE_WIDTH: f32 = WIDTH - 16.0;

/// One line of the picker's list.
enum Line {
    Title(String),
    Info(String),
    Emotes(Vec<Arc<Emote>>),
    /// Favourites that aren't available here, as clickable names.
    Unavailable(Vec<String>),
}

/// Splits a page's rows into lines that fit the picker, so that the
/// list only builds (and loads the images of) the lines on screen: the
/// emoji page has thousands of emotes.
fn lines(rows: Vec<Row>) -> Vec<Line> {
    let mut out = Vec::new();
    for row in rows {
        match row {
            Row::Title(title) => out.push(Line::Title(title)),
            Row::Info(text) => out.push(Line::Info(text)),
            Row::Unavailable(names) => out.push(Line::Unavailable(names)),
            Row::Emotes(emotes) => {
                let mut line = Vec::new();
                let mut width = 0.0;
                for emote in emotes {
                    let w = emote.images.size[0] + 4.0;
                    if !line.is_empty() && width + w > LINE_WIDTH {
                        out.push(Line::Emotes(std::mem::take(&mut line)));
                        width = 0.0;
                    }
                    width += w;
                    line.push(emote);
                }
                if !line.is_empty() {
                    out.push(Line::Emotes(line));
                }
            }
        }
    }
    out
}

/// The box for the picker of a chat that is lower than [`MIN_ROOM`]. It
/// lies over what is above `chat`, and only as far over the message box as
/// `page`, the window's part for the splits, has no room above.
fn raised_room(chat: Bounds<Pixels>, page: Bounds<Pixels>) -> Bounds<Pixels> {
    let mut room = chat;
    room.size.height = px(MIN_ROOM).min(page.size.height);
    room.origin.y = (chat.bottom() - room.size.height).max(page.top());
    room
}

/// A picker that doesn't fit its chat, and the chat's box.
type Raised = Rc<RefCell<Option<(AnyElement, Bounds<Pixels>)>>>;

/// The open picker.
pub(super) struct Picker {
    /// The split whose channel's emotes it shows and whose input it
    /// types into.
    pub(super) split: SplitId,
    tab: Tab,
    search: Entity<ChatInput>,
    _subscriptions: [Subscription; 3],
    lines: Vec<Line>,
    /// The tab and search text the lines were made for.
    shown: Option<(Tab, String)>,
    /// A favourite changed: the settings are saved when it closes.
    unsaved: bool,
    list: ListState,
    focus_search: bool,
    /// Within a frame: the picker on its way from its chat to
    /// [`ChatWindow::raised_emote_picker`].
    raised: Raised,
}

impl ChatWindow {
    /// `SplitInput::openEmotePopup`: opens the picker for `split`, or
    /// closes the one that is open for it.
    pub(super) fn toggle_emote_picker(&mut self, split: SplitId, cx: &mut Context<Self>) {
        if self.picker.as_ref().is_some_and(|p| p.split == split) {
            self.close_emote_picker(cx);
            return;
        }
        let colors = self.input_colors();
        let search = cx.new(|cx| ChatInput::new(colors, cx));
        // Moving the cursor is an edit too: only new text is a new page.
        let edited = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if *event == InputEvent::Edited {
                this.refresh_emote_picker(false, cx);
            }
        });
        // Enter takes the text out of the field: it goes back.
        let entered = cx.subscribe(&search, |_, search, Submit(text), cx| {
            let text = text.clone();
            search.update(cx, |search, cx| {
                search.set_text_and_cursor(&text, usize::MAX, cx);
            });
        });
        let cancelled = cx.subscribe(&search, |this, _, _: &Cancelled, cx| {
            this.close_emote_picker(cx);
        });
        self.picker = Some(Picker {
            split,
            // Subs is selected when it opens.
            tab: Tab::Subs,
            search,
            _subscriptions: [edited, entered, cancelled],
            lines: Vec::new(),
            shown: None,
            unsaved: false,
            list: ListState::new(0, ListAlignment::Top, px(400.0)),
            focus_search: true,
            raised: Raised::default(),
        });
        self.refresh_emote_picker(true, cx);
    }

    pub(super) fn close_emote_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker.take() {
            self.menu = None;
            if picker.unsaved && self.session.settings.save() == SaveResult::Failed {
                tracing::warn!("could not save the favourite emotes");
            }
            // Typing goes back to the split, or stays in one that was
            // clicked since.
            self.focus_input = true;
            cx.notify();
        }
    }

    /// Closes the picker if it is `split`'s, and says whether it was.
    pub(super) fn close_picker_of(&mut self, split: SplitId, cx: &mut Context<Self>) -> bool {
        let open = self.picker.as_ref().is_some_and(|p| p.split == split);
        if open {
            self.close_emote_picker(cx);
        }
        open
    }

    /// The picker follows the layout: it closes with its split, and
    /// shows the split's new channel.
    pub(super) fn emote_picker_layout_changed(&mut self, cx: &mut Context<Self>) {
        let Some(split) = self.picker.as_ref().map(|p| p.split) else {
            return;
        };
        if self.inputs.contains_key(&split) {
            self.refresh_emote_picker(true, cx);
        } else {
            self.close_emote_picker(cx);
        }
    }

    /// Emotes that load after the picker opened fill a page that had
    /// none.
    pub(super) fn emote_picker_tick(&mut self, cx: &mut Context<Self>) {
        let empty = self.picker.as_ref().is_some_and(|picker| {
            !picker
                .lines
                .iter()
                .any(|line| matches!(line, Line::Emotes(_)))
        });
        if empty {
            self.refresh_emote_picker(true, cx);
        }
    }

    /// Fills the list for the tab or the search text. Without `force`,
    /// only when those changed. The list stays where it was scrolled to
    /// unless it shows another page.
    fn refresh_emote_picker(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(picker) = &self.picker else {
            return;
        };
        let search = picker.search.read(cx).text().trim().to_owned();
        let shown = Some((picker.tab, search.clone()));
        let same_page = picker.shown == shown;
        if same_page && !force {
            return;
        }
        let rows = match self.split_channel(picker.split) {
            Some(channel) if !search.is_empty() => emote_popup::search(channel, &search),
            Some(channel) => {
                let favourites: Vec<String> = self.session.settings.get(&keys::FAVOURITE_EMOTES);
                emote_popup::page(picker.tab, channel, &favourites)
            }
            None => Vec::new(),
        };
        let lines = lines(rows);
        if let Some(picker) = &mut self.picker {
            let top = picker.list.logical_scroll_top();
            picker.list.reset(lines.len());
            if same_page {
                picker.list.scroll_to(top);
            }
            picker.lines = lines;
            picker.shown = shown;
        }
        cx.notify();
    }

    /// A click on an emote or a name in the picker.
    fn pick_emote(&mut self, name: &str, modifiers: gpui::Modifiers, cx: &mut Context<Self>) {
        let Some(split) = self.picker.as_ref().map(|p| p.split) else {
            return;
        };
        if modifiers.control || modifiers.platform {
            self.toggle_favourite_emote(split, name, cx);
            if !modifiers.shift {
                return;
            }
        }
        if let Some(entry) = self.inputs.get(&split) {
            entry.input.update(cx, |input, cx| {
                let (text, cursor) =
                    emote_popup::insert_emote(input.text(), input.cursor_chars(), name);
                input.set_text_and_cursor(&text, cursor, cx);
            });
        }
        // The text changed without a key: a running completion or a
        // reply whose name it broke ends.
        self.input_event(split, InputEvent::Edited, cx);
    }

    /// Adds `name` to the favourites, or removes it.
    pub(super) fn toggle_favourite_emote(
        &mut self,
        split: SplitId,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let mut favourites: Vec<String> = self.session.settings.get(&keys::FAVOURITE_EMOTES);
        if let Some(channel) = self.split_channel(split) {
            emote_popup::toggle_favourite(&mut favourites, channel, name);
        }
        // Cancel in the settings, if they are open, doesn't undo it.
        self.session
            .settings
            .change_for_good(|s| s.set(&keys::FAVOURITE_EMOTES, favourites.clone()));
        if let Some(picker) = &mut self.picker {
            picker.unsaved = true;
        }
        self.refresh_emote_picker(true, cx);
    }

    /// Whether `name` is a favourite, for the right-click entry.
    pub(super) fn is_favourite_emote(&self, name: &str) -> bool {
        let favourites: Vec<String> = self.session.settings.get(&keys::FAVOURITE_EMOTES);
        favourites.iter().any(|f| f == name)
    }

    fn picker_line(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(picker) = &self.picker else {
            return div().into_any_element();
        };
        let split = picker.split;
        let system = self.style.system;
        // The list gives its items no ids of their own: without one per
        // line, the emotes of every line would share clicks, tooltips
        // and animation frames.
        let line = div()
            .id(("emote-line", index))
            .w_full()
            .flex()
            .flex_wrap()
            .justify_center();
        match picker.lines.get(index) {
            None => div().into_any_element(),
            Some(Line::Title(title)) => line
                .pt(px(6.0))
                .pb(px(2.0))
                .child(SharedString::from(title.clone()))
                .into_any_element(),
            Some(Line::Info(text)) => line
                .py(px(4.0))
                .text_color(system)
                .child(SharedString::from(text.clone()))
                .into_any_element(),
            Some(Line::Unavailable(names)) => {
                let link = self.style.link;
                let names = names.clone();
                line.gap(px(6.0))
                    .children(names.into_iter().enumerate().map(|(i, name)| {
                        let pick = name.clone();
                        div()
                            .id(("unavailable", i))
                            .cursor_pointer()
                            .text_color(link)
                            .child(SharedString::from(name))
                            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                                this.pick_emote(&pick, event.modifiers(), cx);
                            }))
                    }))
                    .into_any_element()
            }
            Some(Line::Emotes(emotes)) => {
                let emotes = emotes.clone();
                let scale = self.style.pixels_per_point;
                let mut line = line.gap(px(4.0)).pb(px(4.0));
                for (i, emote) in emotes.into_iter().enumerate() {
                    let [w, h] = emote.images.size;
                    let loaded = emote.images.best_for(scale).and_then(|image| {
                        match self.images.get(&image.url) {
                            Lookup::Ready(loaded) => Some(loaded),
                            Lookup::Loading | Lookup::Failed => None,
                        }
                    });
                    let mut holder = div().flex_none().h(px(h)).rounded(px(2.0));
                    holder = match &loaded {
                        Some(loaded) => {
                            // As tall as the emote is in chat, as wide
                            // as the image makes that.
                            let aspect = loaded.size[0] / loaded.size[1].max(1.0);
                            holder
                                .w(px(h * aspect))
                                .child(crate::animation::image(loaded.image.clone()))
                        }
                        None => holder
                            .w(px(w))
                            .bg(theme_color(self.theme.splits.input.background)),
                    };
                    let large = chatterino_session::tooltip_image(&emote.images);
                    let tip = vec![(large, SharedString::from(emote.tooltip.clone()))];
                    let pick = emote.name.clone();
                    let menu = emote.name.clone();
                    line = line.child(
                        holder
                            .id(("emote", i))
                            .cursor_pointer()
                            .tooltip(tooltip(tip))
                            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                                this.pick_emote(&pick, event.modifiers(), cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, _, window, cx| {
                                    this.open_favourite_menu(split, &menu, window, cx);
                                }),
                            ),
                    );
                }
                line.into_any_element()
            }
        }
    }

    /// The search field gets the keys when the picker opens.
    pub(super) fn focus_emote_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.picker
            && std::mem::take(&mut picker.focus_search)
        {
            window.focus(&picker.search.read(cx).focus_handle(cx), cx);
            self.focus_split = Some(picker.split);
        }
    }

    /// The split the picker types for, while its search box has the keys.
    pub(super) fn searching_emotes_for(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<SplitId> {
        let picker = self.picker.as_ref()?;
        let searching = picker.search.focus_handle(cx).is_focused(window);
        searching.then_some(picker.split)
    }

    /// The picker, drawn over the bottom of `split`'s chat: an element
    /// for the chat's own box, which can be much lower than the split
    /// (a long message, a pinned message, a poll). Where it is too low,
    /// [`Self::raised_emote_picker`] draws the picker.
    pub(super) fn emote_picker(
        &self,
        split: SplitId,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let picker = self.picker.as_ref().filter(|p| p.split == split)?;
        let splits = &self.theme.splits;
        let border = theme_color(splits.header.border);
        let selected = theme_color(splits.input.background);
        let searching = !picker.search.read(cx).text().trim().is_empty();
        let title = self
            .split_channel(split)
            .map(|channel| format!("Emotes in {}", platform::tag(&channel.name)))
            .unwrap_or_default();
        let header = div()
            .w_full()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .child(SharedString::from(title))
            .child(
                div()
                    .id("close-emote-picker")
                    .px(px(4.0))
                    .cursor_pointer()
                    .child("\u{00d7}")
                    .on_click(cx.listener(|this, _, _, cx| this.close_emote_picker(cx))),
            );
        let search = div()
            .w_full()
            .flex_none()
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(3.0))
            .border_1()
            .border_color(border)
            .bg(selected)
            .font_family(self.style.font.clone())
            .text_size(px(13.0))
            .line_height(px(17.0))
            .child(picker.search.clone());
        let tab = picker.tab;
        let tabs = div().w_full().flex().flex_none().gap(px(2.0)).children(
            Tab::ALL.into_iter().enumerate().map(|(i, t)| {
                div()
                    .id(("emote-tab", i))
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(3.0))
                    .cursor_pointer()
                    .when(t == tab, |tab| tab.bg(selected))
                    .child(t.title())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(picker) = &mut this.picker {
                            picker.tab = t;
                        }
                        this.refresh_emote_picker(false, cx);
                    }))
            }),
        );
        let this = cx.weak_entity();
        let rows = list(picker.list.clone(), move |index, _, cx| {
            this.upgrade().map_or_else(
                || div().into_any_element(),
                |this| this.update(cx, |this, cx| this.picker_line(index, cx)),
            )
        })
        .size_full();
        let panel = div()
            // As big as it likes to be, less when the box is smaller.
            .w(px(WIDTH))
            .max_w_full()
            .h(px(HEIGHT))
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(8.0))
            .border_1()
            .border_color(border)
            .bg(theme_color(splits.header.background))
            .text_size(px(12.0))
            .text_color(theme_color(splits.header.text))
            .occlude()
            .child(header)
            .child(search)
            // The search goes through every tab.
            .when(!searching, |panel| panel.child(tabs))
            .child(
                div()
                    .id(("emote-list", split))
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(rows),
            );
        let mut picker_box = div()
            .size_full()
            .p(px(MARGIN))
            .flex()
            .flex_col()
            .items_end()
            .justify_end()
            .child(self.floating(panel, ("emote-picker-panel", split)))
            .into_any_element();
        let raised = Rc::clone(&picker.raised);
        // A completion list, which Enter takes a row of, isn't covered.
        let list_open = self.inputs.keys().any(|split| self.popup_open(*split));
        Some(
            canvas(
                move |mut chat, window, cx| {
                    if chat.size.height < px(MIN_ROOM) && !list_open {
                        // What is above the chat can push it out of a low
                        // split, which cuts it off there.
                        let end = window.content_mask().bounds.bottom();
                        chat.origin.y = chat.origin.y.min(end - chat.size.height);
                        *raised.borrow_mut() = Some((picker_box, chat));
                        return None;
                    }
                    picker_box.prepaint_as_root(chat.origin, chat.size.into(), window, cx);
                    Some(picker_box)
                },
                paint_picker,
            )
            .absolute()
            .inset_0(),
        )
    }

    /// The picker of a chat that is too low for it: an element for the
    /// box of all splits, after them, so that it lies over them and gets
    /// the mouse there.
    pub(super) fn raised_emote_picker(&self) -> Option<impl IntoElement + use<>> {
        let raised = Rc::clone(&self.picker.as_ref()?.raised);
        Some(
            canvas(
                move |page, window, cx| {
                    let (mut picker_box, chat) = raised.take()?;
                    let room = raised_room(chat, page);
                    picker_box.prepaint_as_root(room.origin, room.size.into(), window, cx);
                    Some(picker_box)
                },
                paint_picker,
            )
            .absolute()
            .inset_0(),
        )
    }
}

fn paint_picker(
    _: Bounds<Pixels>,
    picker_box: Option<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(mut picker_box) = picker_box {
        picker_box.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use chatterino_providers::{ImageSet, Provider};
    use gpui::{point, size};

    use super::*;

    fn rect(top: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(10.0), px(top)), size(px(400.0), px(height)))
    }

    #[test]
    fn a_low_chat_gives_the_picker_enough_room_in_the_window() {
        let page = rect(30.0, 660.0);
        // A split of 220 px with a full message box, 44 px of chat left:
        // over what is above it, and the message box stays free.
        assert_eq!(raised_room(rect(276.0, 44.0), page), rect(112.0, MIN_ROOM));
        // The same split at the top of the window: down over the message
        // box, no higher than the window's splits.
        assert_eq!(raised_room(rect(56.0, 44.0), page), rect(30.0, MIN_ROOM));
        // Nothing left of the chat at all.
        assert_eq!(raised_room(rect(690.0, 0.0), page), rect(482.0, MIN_ROOM));
        // A window lower than the picker.
        let page = rect(30.0, 120.0);
        assert_eq!(raised_room(rect(56.0, 44.0), page), page);
    }

    fn emote(name: &str, width: f32) -> Arc<Emote> {
        Arc::new(Emote {
            name: name.to_owned(),
            id: name.to_owned(),
            provider: Provider::Twitch,
            images: ImageSet {
                images: [None, None, None],
                size: [width, 28.0],
                fit: false,
            },
            zero_width: false,
            tooltip: String::new(),
            home_page: None,
        })
    }

    #[test]
    fn emotes_break_into_lines_that_fit() {
        // 32 px each with the gap: eight fit in 284 px.
        let emotes = (0..20).map(|i| emote(&i.to_string(), 28.0)).collect();
        let lines = lines(vec![Row::Title("Twitch".to_owned()), Row::Emotes(emotes)]);
        let counts: Vec<usize> = lines
            .iter()
            .map(|line| match line {
                Line::Emotes(emotes) => emotes.len(),
                _ => 0,
            })
            .collect();
        assert_eq!(counts, [0, 8, 8, 4]);
    }

    #[test]
    fn a_wide_emote_gets_a_line_of_its_own() {
        let lines = lines(vec![Row::Emotes(vec![
            emote("a", 28.0),
            emote("wide", 400.0),
            emote("b", 28.0),
        ])]);
        assert_eq!(lines.len(), 3);
    }
}

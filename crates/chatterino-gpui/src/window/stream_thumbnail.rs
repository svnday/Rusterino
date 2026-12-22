//! The live stream's picture in a split header's tooltip
//! (`thumbnailSizeStream`, `SplitHeader::updateChannelText` and
//! `formatTooltip`): the title, the thumbnail, then the rest. It is
//! fetched while the pointer is on the header. Same rules as egui.

use std::cell::RefCell;
use std::rc::Rc;

use chatterino_core::layout::{Split, SplitId};
use chatterino_core::split_header::stream_thumbnail_url;
use chatterino_session::split_menu::split_channel_name;
use chatterino_settings::keys;
use gpui::{App, Context, SharedString, Window, div, img, prelude::*, px};

use super::ChatWindow;
use super::header::text_tooltip;
use crate::images::{Loaded, Lookup};

/// The hovered header's thumbnail. Tooltips read it when they show,
/// after the pointer rested a while: by then it may have come.
#[derive(Default)]
pub(super) struct Thumbnail {
    url: Option<String>,
    shown: Rc<RefCell<Option<Shown>>>,
}

#[derive(Clone)]
struct Shown {
    split: SplitId,
    image: Option<Loaded>,
    failed: bool,
}

struct ThumbnailTooltip {
    head: Option<SharedString>,
    image: Option<Loaded>,
    failed: bool,
    rest: SharedString,
}

impl Render for ThumbnailTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let line = |text: SharedString| div().min_h(px(14.0)).child(text);
        let lines = |text: &SharedString| {
            text.lines()
                .map(|l| line(SharedString::from(l.to_owned())))
                .collect::<Vec<_>>()
        };
        div()
            .max_w(px(380.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(3.0))
            .bg(gpui::rgb(0x1e1e1e))
            .border_1()
            .border_color(gpui::rgb(0x505050))
            .text_size(px(12.0))
            .text_color(gpui::rgb(0xe0e0e0))
            .flex()
            .flex_col()
            .items_center()
            .children(self.head.as_ref().map(lines).unwrap_or_default())
            .children(self.image.as_ref().map(|loaded| {
                img(loaded.image.clone())
                    .w(px(loaded.size[0]))
                    .h(px(loaded.size[1]))
            }))
            .when(self.failed, |d| {
                d.child(line("Couldn't fetch thumbnail".into()))
            })
            .children(lines(&self.rest))
    }
}

impl ChatWindow {
    /// The thumbnail's address for a split, while its channel is live.
    fn thumbnail_url(&self, split: &Split) -> Option<String> {
        let channel = self.session.state.channel(&split_channel_name(split)?)?;
        if !channel.live.status.live || !channel.is_twitch() {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        stream_thumbnail_url(
            &channel.name,
            self.session.settings.get(&keys::THUMBNAIL_SIZE_STREAM),
            now,
        )
    }

    /// The pointer came onto or left a split's header.
    pub(super) fn header_hovered(&mut self, split: &Split, hovered: bool) {
        let mut shown = self.thumbnail.shown.borrow_mut();
        if hovered {
            self.thumbnail.url = self.thumbnail_url(split);
            *shown = self.thumbnail.url.as_ref().map(|_| Shown {
                split: split.id,
                image: None,
                failed: false,
            });
        } else if shown.as_ref().is_some_and(|s| s.split == split.id) {
            self.thumbnail.url = None;
            *shown = None;
        }
        drop(shown);
        self.poll_thumbnail();
    }

    /// Fetches the hovered header's thumbnail, and sees whether it came.
    pub(super) fn poll_thumbnail(&mut self) {
        let Some(url) = &self.thumbnail.url else {
            return;
        };
        let lookup = self.images.get(url);
        let mut shown = self.thumbnail.shown.borrow_mut();
        let Some(shown) = shown.as_mut() else {
            return;
        };
        match lookup {
            Lookup::Ready(loaded) => shown.image = Some(loaded),
            Lookup::Loading => {}
            Lookup::Failed => shown.failed = true,
        }
    }

    /// The header's tooltip: with the thumbnail when there is one.
    pub(super) fn header_tooltip(
        &self,
        split: &Split,
        tooltip: SharedString,
    ) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
        let id = split.id;
        let shown = self.thumbnail.shown.clone();
        let has_title = split_channel_name(split)
            .and_then(|name| self.session.state.channel(&name))
            .is_some_and(|c| !c.live.status.title.is_empty());
        move |_, cx| match shown.borrow().clone().filter(|s| s.split == id) {
            None => text_tooltip(tooltip.clone(), cx),
            Some(Shown { image, failed, .. }) => {
                let (head, rest) = match tooltip.split_once("\n\n") {
                    Some((head, rest)) if has_title => (Some(head.to_owned().into()), rest),
                    _ => (None, tooltip.as_ref()),
                };
                let view = ThumbnailTooltip {
                    head,
                    image,
                    failed,
                    rest: rest.to_owned().into(),
                };
                cx.new(|_| view).into()
            }
        }
    }
}

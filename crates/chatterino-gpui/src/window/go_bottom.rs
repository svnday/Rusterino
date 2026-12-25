//! "More messages below" (`ChannelView::goToBottom_`): a bar over the
//! bottom of a scrolled-up chat; a click goes back to the newest messages
//! after 180 ms, like C++'s `QTimer::singleShot`.

use std::time::Duration;

use chatterino_core::layout::SplitId;
use gpui::{Context, FollowMode, div, prelude::*, px, rgba};

use super::ChatWindow;

/// `goToBottom_`'s height, `scale() * 26`.
const HEIGHT: f32 = 26.0;
/// The click scrolls after this long.
const DELAY: Duration = Duration::from_millis(180);
/// Time between checks that the end is shown.
const RETRY: Duration = Duration::from_millis(60);

impl ChatWindow {
    /// The bar, while `split`'s chat isn't showing its newest message.
    pub(super) fn go_bottom_bar(
        &self,
        split: SplitId,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let view = self.splits.get(&split)?;
        // Scrolling up stops following the tail; the end's position may be
        // unknown (rows above not measured yet), so only a known "at the
        // end" hides the bar.
        if view.list.is_following_tail() || view.list.is_scrolled_to_end() == Some(true) {
            return None;
        }
        Some(
            div()
                .id(("go-bottom", split))
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                // `background-color: rgba(0,0,0,0.66); color: #FFF;`
                .bg(rgba(0x0000_00a8))
                .hover(|s| s.bg(rgba(0x2020_20c0)))
                .text_color(rgba(0xffff_ffff))
                .text_size(px(12.0))
                .cursor_pointer()
                // The wheel still scrolls the chat under it.
                .block_mouse_except_scroll()
                .capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                    this.split_pressed(split, window, cx);
                }))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(DELAY).await;
                        // Rows below weren't measured and messages keep
                        // coming, so one jump can land short: check again
                        // a few times until the end is really shown.
                        for _ in 0..8 {
                            let done = this
                                .update(cx, |this, cx| {
                                    let Some(view) = this.splits.get(&split) else {
                                        return true;
                                    };
                                    if view.list.is_following_tail()
                                        && view.list.is_scrolled_to_end() != Some(false)
                                    {
                                        return true;
                                    }
                                    view.slide.stop();
                                    view.list.scroll_to_end();
                                    view.list.set_follow_mode(FollowMode::Tail);
                                    cx.notify();
                                    false
                                })
                                .unwrap_or(true);
                            if done {
                                break;
                            }
                            cx.background_executor().timer(RETRY).await;
                        }
                    })
                    .detach();
                }))
                .child("More messages below"),
        )
    }
}

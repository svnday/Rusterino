//! `Notebook::performLayout`: where the tabs, the "+" button, the
//! notebook's own buttons (settings, account), the divider line and the
//! selected page go, for tabs on any side of the window.
//!
//! One divergence: without Qt's custom window frame the C++ puts the
//! buttons before the tabs. The Rust app keeps them at the right end of
//! the tab rows for tabs on top or bottom (where the C++ title bar has
//! them on Windows), and above the tabs for tabs on a side, like the C++.

use crate::layout::Rect;

/// `NOTEBOOK_TAB_HEIGHT`.
pub const TAB_HEIGHT: f32 = 28.0;
/// A tab's platform logo: its size, and the gap to what follows it.
pub const TAB_LOGO: f32 = 12.0;
pub const TAB_LOGO_GAP: f32 = 4.0;

/// A tab's height at `scale`.
pub fn tab_height(scale: f32) -> f32 {
    (TAB_HEIGHT * scale).floor()
}

/// The `LayoutContext` sizes at the notebook's scale, in whole pixels.
struct Sizes {
    tab_height: f32,
    /// The margin at the edges (`spacing`) and the divider line's
    /// thickness. At least a pixel, so the line never disappears.
    spacing: f32,
    /// The gap between tabs (`tabSpacer`).
    tab_spacer: f32,
    /// The "+" button's sides (`resizeAddButton`).
    add_button: f32,
    /// The height of the notebook's own buttons (`buttonHeight`).
    button_height: f32,
    /// What the tabs take up at least (`minimumTabAreaSpace`).
    min_area: f32,
}

impl Sizes {
    fn new(scale: f32) -> Self {
        let tab_height = tab_height(scale);
        Self {
            tab_height,
            spacing: (2.0 * scale).floor().max(1.0),
            tab_spacer: scale.floor().max(1.0),
            add_button: ((TAB_HEIGHT - 1.0) * scale).floor(),
            button_height: tab_height - 1.0,
            min_area: (tab_height * 0.5).floor(),
        }
    }
}

/// The room kept free on each side of a tab's name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NameMargins {
    pub left: f32,
    /// More than on the left when there is a close button.
    pub right: f32,
}

impl NameMargins {
    /// `NotebookTab::paintEvent`'s text rect at `scale`, with a close
    /// button (`x`) or without.
    pub fn new(compact: bool, x: bool, scale: f32) -> Self {
        let divider = if compact { 1.5 } else { 1.0 };
        let left = (4.0 * scale / divider).floor();
        let right = left + if x { tab_height(scale) / 2.0 } else { 0.0 };
        Self { left, right }
    }

    /// The least a tab adds to its name's width so that the name fits in
    /// the exact middle ("Center tab names"), without touching the close
    /// button.
    pub fn centered_extra(self, scale: f32) -> f32 {
        2.0 * (self.left.max(self.right) + 3.0 * scale)
    }

    /// The left margin that puts a name `name` wide in the exact middle of
    /// a tab `tab` wide, when the name is centered between the margins. A
    /// name too long for that moves left, up to the usual margin, before
    /// any of it is cut.
    pub fn centered_left(self, tab: f32, name: f32) -> f32 {
        let room = (tab - self.right - name).max(self.left);
        self.right.max(self.left).min(room)
    }
}

/// `/appearance/tabDirection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabLocation {
    #[default]
    Top,
    Left,
    Right,
    Bottom,
}

impl TabLocation {
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// What the layout needs to know.
#[derive(Debug, Clone)]
pub struct LayoutInput<'a> {
    pub location: TabLocation,
    /// The notebook's size.
    pub width: f32,
    pub height: f32,
    /// `scale()`: how much bigger the tabs are. The widths and heights
    /// here are the ones on screen, already scaled.
    pub scale: f32,
    /// `minimumTabWidth` of each shown tab, in order.
    pub tab_widths: &'a [f32],
    /// The width of each of the notebook's own buttons, in order.
    pub buttons: &'a [f32],
    /// `showTabs_`: false when all tabs are hidden.
    pub show_tabs: bool,
    /// `/appearance/growWrappedNotebookLines`.
    pub grow_lines: bool,
}

/// Where everything goes.
#[derive(Debug, Clone, PartialEq)]
pub struct NotebookLayout {
    /// One rect per shown tab, in the order given.
    pub tabs: Vec<Rect>,
    /// The "+" button, unless tabs are hidden.
    pub add_button: Option<Rect>,
    pub buttons: Vec<Rect>,
    /// The divider lines between the tabs and the page.
    pub lines: Vec<Rect>,
    /// The selected tab's splits.
    pub page: Rect,
}

pub fn layout(input: &LayoutInput) -> NotebookLayout {
    if input.location.is_vertical() {
        vertical(input)
    } else {
        horizontal(input)
    }
}

/// `performHorizontalLayout`.
fn horizontal(input: &LayoutInput) -> NotebookLayout {
    let sizes = Sizes::new(input.scale);
    let bottom_tabs = input.location == TabLocation::Bottom;
    let reverse = if bottom_tabs { -1.0 } else { 1.0 };
    let buttons_width: f32 = input.buttons.iter().sum();
    let left = sizes.spacing;
    let right = input.width - sizes.spacing - buttons_width;
    let first_y = if bottom_tabs {
        input.height - sizes.tab_height - sizes.tab_spacer
    } else {
        0.0
    };
    let mut out = NotebookLayout {
        tabs: Vec::with_capacity(input.tab_widths.len()),
        add_button: None,
        buttons: Vec::new(),
        lines: Vec::new(),
        page: Rect::new(0.0, 0.0, 0.0, 0.0),
    };
    let mut bx = right;
    for w in input.buttons {
        out.buttons
            .push(Rect::new(bx, first_y, *w, sizes.button_height));
        bx += w;
    }
    let consumed_button_heights = if input.buttons.is_empty() {
        0.0
    } else {
        sizes.tab_height
    };

    let mut x = left;
    let mut y = first_y;
    if input.show_tabs {
        let mut row_start = 0;
        let count = input.tab_widths.len();
        for (i, w) in input.tab_widths.iter().copied().enumerate() {
            let is_last = i + 1 == count;
            // `addButtonWidth` is the full tab height here.
            let fits = (if is_last { sizes.tab_height } else { 0.0 }) + x + w <= right;
            if i != 0 && !fits {
                if input.grow_lines {
                    grow_line(&mut out.tabs[row_start..i], left, right, sizes.tab_spacer);
                }
                y += sizes.tab_height * reverse;
                x = left;
                row_start = i;
            }
            out.tabs.push(Rect::new(x, y, w, sizes.tab_height));
            x += w + sizes.tab_spacer;
        }
        out.add_button = Some(Rect::new(x, y, sizes.add_button, sizes.add_button));
        if !bottom_tabs {
            y += sizes.tab_height;
        }
    }

    if bottom_tabs {
        // `y` is the top of the last row.
        let consumed = (input.height - y)
            .max(consumed_button_heights)
            .max(sizes.min_area);
        let tabs_start = input.height - consumed - sizes.spacing;
        out.lines
            .push(Rect::new(0.0, tabs_start, input.width, sizes.spacing));
        out.page = Rect::new(0.0, 0.0, input.width, tabs_start.max(0.0));
    } else {
        let y = y.max(consumed_button_heights).max(sizes.min_area);
        out.lines
            .push(Rect::new(0.0, y, input.width, sizes.spacing));
        let top = y + sizes.spacing;
        out.page = Rect::new(0.0, top, input.width, (input.height - top).max(0.0));
    }
    out
}

/// `layoutWrappedLine`: with `growWrappedNotebookLines`, the tabs of a
/// full row share its free space.
fn grow_line(line: &mut [Rect], left: f32, right: f32, tab_spacer: f32) {
    if line.is_empty() {
        return;
    }
    let used: f32 = line.iter().map(|r| r.w + tab_spacer).sum();
    let per_item = ((right - left - used) / line.len() as f32).floor();
    let mut x = left;
    let last = line.len() - 1;
    for (i, rect) in line.iter_mut().enumerate() {
        rect.x = x;
        rect.w = if i == last {
            // The last tab gets what rounding left over.
            right - x
        } else {
            rect.w + per_item
        };
        x += rect.w + tab_spacer;
    }
}

/// `performVerticalLayout`.
fn vertical(input: &LayoutInput) -> NotebookLayout {
    let sizes = Sizes::new(input.scale);
    let right_tabs = input.location == TabLocation::Right;
    let left = sizes.spacing;
    let right = input.width - sizes.spacing;
    let mut out = NotebookLayout {
        tabs: Vec::new(),
        add_button: None,
        buttons: Vec::new(),
        lines: Vec::new(),
        page: Rect::new(0.0, 0.0, 0.0, 0.0),
    };

    // The buttons along the top, from the tabs' side.
    let consumed_button_widths;
    let mut x;
    if right_tabs {
        x = right;
        for w in input.buttons.iter().rev() {
            x -= w;
            out.buttons.push(Rect::new(x, 0.0, *w, sizes.button_height));
        }
        out.buttons.reverse();
        consumed_button_widths = right - x;
        x = right;
    } else {
        x = left;
        for w in input.buttons {
            out.buttons.push(Rect::new(x, 0.0, *w, sizes.button_height));
            x += w;
        }
        consumed_button_widths = x;
        x = left;
    }

    let top = if input.buttons.is_empty() {
        0.0
    } else {
        sizes.tab_height + sizes.spacing
    } + sizes.tab_spacer;
    let per_column =
        ((input.height - top) / (sizes.tab_height + sizes.tab_spacer)).floor() as usize;

    if input.show_tabs && per_column > 0 {
        out.tabs = vec![Rect::new(0.0, 0.0, 0.0, 0.0); input.tab_widths.len()];
        let count = input.tab_widths.len() + 1;
        let columns = count.div_ceil(per_column);
        for col in 0..columns {
            let last_column = col + 1 == columns;
            let start = col * per_column;
            let end = ((col + 1) * per_column).min(input.tab_widths.len());
            let mut largest = input.tab_widths[start.min(end)..end]
                .iter()
                .copied()
                .fold(0.0, f32::max);
            if last_column {
                largest = largest.max(sizes.add_button);
                largest = if right_tabs {
                    largest.max(consumed_button_widths - (right - x))
                } else {
                    largest.max(consumed_button_widths - x)
                };
            }
            if right_tabs {
                x -= largest;
                if col != 0 {
                    x -= sizes.spacing;
                }
            }
            let mut y = top;
            for rect in &mut out.tabs[start.min(end)..end] {
                *rect = Rect::new(x, y, largest, sizes.tab_height);
                y += sizes.tab_height + sizes.tab_spacer;
            }
            if last_column {
                out.add_button = Some(Rect::new(x, y, sizes.add_button, sizes.add_button));
            }
            if !right_tabs {
                x += largest + sizes.spacing;
            }
        }
    }

    let line_offset;
    if right_tabs {
        x -= sizes.spacing;
        let consumed = (right - x).max(consumed_button_widths).max(sizes.min_area);
        let tabs_start = right - consumed;
        line_offset = tabs_start;
        out.page = Rect::new(0.0, 0.0, tabs_start.max(0.0), input.height);
    } else {
        let x = x.max(consumed_button_widths).max(sizes.min_area);
        line_offset = x - sizes.spacing;
        out.page = Rect::new(x, 0.0, (input.width - x).max(0.0), input.height);
    }
    // Notebook::paintEvent: under the buttons, then down the side.
    if !input.buttons.is_empty() {
        if right_tabs {
            out.lines.push(Rect::new(
                line_offset,
                sizes.tab_height,
                input.width - line_offset,
                sizes.spacing,
            ));
        } else {
            out.lines
                .push(Rect::new(0.0, sizes.tab_height, line_offset, sizes.spacing));
        }
    }
    out.lines
        .push(Rect::new(line_offset, 0.0, sizes.spacing, input.height));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(location: TabLocation, widths: &[f32]) -> LayoutInput<'_> {
        LayoutInput {
            location,
            width: 300.0,
            height: 200.0,
            scale: 1.0,
            tab_widths: widths,
            buttons: &[],
            show_tabs: true,
            grow_lines: false,
        }
    }

    #[test]
    fn wraps_rows_on_top() {
        let widths = [100.0, 100.0, 100.0];
        let l = layout(&input(TabLocation::Top, &widths));
        assert_eq!(l.tabs[0], Rect::new(2.0, 0.0, 100.0, 28.0));
        assert_eq!(l.tabs[1], Rect::new(103.0, 0.0, 100.0, 28.0));
        // 204 + 100 + "+" does not fit in 298.
        assert_eq!(l.tabs[2], Rect::new(2.0, 28.0, 100.0, 28.0));
        assert_eq!(l.add_button, Some(Rect::new(103.0, 28.0, 27.0, 27.0)));
        assert_eq!(l.lines, vec![Rect::new(0.0, 56.0, 300.0, 2.0)]);
        assert_eq!(l.page, Rect::new(0.0, 58.0, 300.0, 142.0));
    }

    #[test]
    fn grows_wrapped_rows() {
        let widths = [100.0, 100.0, 100.0];
        let mut i = input(TabLocation::Top, &widths);
        i.grow_lines = true;
        let l = layout(&i);
        // The full row fills 2..298; the last row isn't grown.
        assert_eq!(l.tabs[0].x, 2.0);
        assert_eq!(l.tabs[1].x + l.tabs[1].w, 298.0);
        assert_eq!(l.tabs[2].w, 100.0);
    }

    #[test]
    fn bottom_rows_go_up() {
        let widths = [100.0, 100.0, 100.0];
        let l = layout(&input(TabLocation::Bottom, &widths));
        assert_eq!(l.tabs[0].y, 171.0);
        assert_eq!(l.tabs[2].y, 143.0);
        // consumed = 200 - 143 = 57, line at 200 - 57 - 2.
        assert_eq!(l.lines, vec![Rect::new(0.0, 141.0, 300.0, 2.0)]);
        assert_eq!(l.page, Rect::new(0.0, 0.0, 300.0, 141.0));
    }

    #[test]
    fn left_columns() {
        let widths = [60.0, 80.0, 40.0, 50.0, 30.0, 20.0, 70.0];
        let l = layout(&input(TabLocation::Left, &widths));
        // (200 - 1) / 29 = 6 per column; 8 items → 2 columns.
        assert_eq!(l.tabs[0], Rect::new(2.0, 1.0, 80.0, 28.0));
        assert_eq!(l.tabs[5], Rect::new(2.0, 146.0, 80.0, 28.0));
        assert_eq!(l.tabs[6], Rect::new(84.0, 1.0, 70.0, 28.0));
        assert_eq!(l.add_button, Some(Rect::new(84.0, 30.0, 27.0, 27.0)));
        assert_eq!(l.page, Rect::new(156.0, 0.0, 144.0, 200.0));
        assert_eq!(l.lines, vec![Rect::new(154.0, 0.0, 2.0, 200.0)]);
    }

    #[test]
    fn right_columns_with_buttons() {
        let widths = [60.0];
        let mut i = input(TabLocation::Right, &widths);
        i.buttons = &[28.0, 28.0];
        let l = layout(&i);
        assert_eq!(l.buttons[0], Rect::new(242.0, 0.0, 28.0, 27.0));
        assert_eq!(l.buttons[1], Rect::new(270.0, 0.0, 28.0, 27.0));
        assert_eq!(l.tabs[0], Rect::new(238.0, 31.0, 60.0, 28.0));
        assert_eq!(l.page, Rect::new(0.0, 0.0, 236.0, 200.0));
    }

    #[test]
    fn centers_names_beside_a_close_button() {
        let m = NameMargins::new(false, true, 1.0);
        assert_eq!((m.left, m.right), (4.0, 18.0));
        // Where the name starts, centered between the margins.
        fn start_of(m: NameMargins, tab: f32, name: f32) -> f32 {
            let left = m.centered_left(tab, name);
            left + (tab - left - m.right - name) / 2.0
        }
        let start = |tab, name| start_of(m, tab, name);
        // Any tab at least as wide as asked for has it in the middle.
        for tab in [50.0 + m.centered_extra(1.0), 100.0, 150.0] {
            assert_eq!(start(tab, 50.0), (tab - 50.0) / 2.0);
        }
        // Too long for that: it ends where the close button starts.
        assert_eq!(start(150.0, 120.0), 150.0 - 18.0 - 120.0);
        // Cut at the end: it starts at the usual margin.
        assert_eq!(m.centered_left(150.0, 200.0), 4.0);
        // Compact, and zoomed.
        let m = NameMargins::new(true, true, 2.0);
        assert_eq!((m.left, m.right), (5.0, 33.0));
        assert_eq!(start_of(m, 200.0, 50.0), 75.0);
        // Without a close button both sides are the same already.
        let m = NameMargins::new(false, false, 1.0);
        assert_eq!(m.centered_left(100.0, 50.0), 4.0);
    }

    #[test]
    fn everything_grows_with_the_scale() {
        let widths = [150.0, 150.0];
        let mut i = input(TabLocation::Top, &widths);
        i.scale = 1.5;
        let l = layout(&i);
        // 28, 27 and 2 px at scale 1; the gap between tabs rounds down.
        assert_eq!(l.tabs[0], Rect::new(3.0, 0.0, 150.0, 42.0));
        // 154 + 150 + "+" does not fit in 297.
        assert_eq!(l.tabs[1], Rect::new(3.0, 42.0, 150.0, 42.0));
        assert_eq!(l.add_button, Some(Rect::new(154.0, 42.0, 40.0, 40.0)));
        assert_eq!(l.lines, vec![Rect::new(0.0, 84.0, 300.0, 3.0)]);
        assert_eq!(l.page, Rect::new(0.0, 87.0, 300.0, 113.0));

        let mut i = input(TabLocation::Left, &widths[..1]);
        i.scale = 2.0;
        i.buttons = &[56.0];
        let l = layout(&i);
        assert_eq!(l.buttons[0], Rect::new(4.0, 0.0, 56.0, 55.0));
        assert_eq!(l.tabs[0], Rect::new(4.0, 62.0, 150.0, 56.0));
        assert_eq!(l.add_button, Some(Rect::new(4.0, 120.0, 54.0, 54.0)));
        assert_eq!(l.page.x, 158.0);
    }

    #[test]
    fn a_small_scale_keeps_the_line_and_the_gaps() {
        let widths = [20.0, 20.0];
        let mut i = input(TabLocation::Top, &widths);
        i.scale = 0.2;
        let l = layout(&i);
        assert_eq!(l.tabs[0], Rect::new(1.0, 0.0, 20.0, 5.0));
        assert_eq!(l.tabs[1].x, 22.0);
        assert_eq!(l.lines[0].h, 1.0);
    }

    #[test]
    fn hidden_tabs_keep_a_strip() {
        let mut i = input(TabLocation::Top, &[]);
        i.show_tabs = false;
        let l = layout(&i);
        assert!(l.add_button.is_none());
        assert_eq!(l.page.y, 16.0);
        let mut i = input(TabLocation::Left, &[50.0]);
        i.show_tabs = false;
        assert!(layout(&i).tabs.is_empty());
    }
}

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
/// The margin at the edges (`spacing`) and the divider line's thickness.
const SPACING: f32 = 2.0;
/// The gap between tabs (`tabSpacer`).
const TAB_SPACER: f32 = 1.0;
/// The "+" button (`resizeAddButton`).
const ADD_BUTTON: f32 = TAB_HEIGHT - 1.0;

/// The room kept free on each side of a tab's name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NameMargins {
    pub left: f32,
    /// More than on the left when there is a close button.
    pub right: f32,
}

impl NameMargins {
    /// `NotebookTab::paintEvent`'s text rect, with a close button (`x`) or
    /// without.
    pub fn new(compact: bool, x: bool) -> Self {
        let left = if compact { 2.0 } else { 4.0 };
        let right = left + if x { TAB_HEIGHT / 2.0 } else { 0.0 };
        Self { left, right }
    }

    /// The least a tab adds to its name's width so that the name fits in
    /// the exact middle ("Center tab names").
    pub fn centered_extra(self) -> f32 {
        2.0 * self.left.max(self.right)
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
    let bottom_tabs = input.location == TabLocation::Bottom;
    let reverse = if bottom_tabs { -1.0 } else { 1.0 };
    let buttons_width: f32 = input.buttons.iter().sum();
    let left = SPACING;
    let right = input.width - SPACING - buttons_width;
    let first_y = if bottom_tabs {
        input.height - TAB_HEIGHT - TAB_SPACER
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
            .push(Rect::new(bx, first_y, *w, TAB_HEIGHT - 1.0));
        bx += w;
    }
    let consumed_button_heights = if input.buttons.is_empty() {
        0.0
    } else {
        TAB_HEIGHT
    };

    let mut x = left;
    let mut y = first_y;
    if input.show_tabs {
        let mut row_start = 0;
        let count = input.tab_widths.len();
        for (i, w) in input.tab_widths.iter().copied().enumerate() {
            let is_last = i + 1 == count;
            // `addButtonWidth` is the full tab height here.
            let fits = (if is_last { TAB_HEIGHT } else { 0.0 }) + x + w <= right;
            if i != 0 && !fits {
                grow_line(&mut out.tabs[row_start..i], left, right, input.grow_lines);
                y += TAB_HEIGHT * reverse;
                x = left;
                row_start = i;
            }
            out.tabs.push(Rect::new(x, y, w, TAB_HEIGHT));
            x += w + TAB_SPACER;
        }
        out.add_button = Some(Rect::new(x, y, ADD_BUTTON, ADD_BUTTON));
        if !bottom_tabs {
            y += TAB_HEIGHT;
        }
    }

    let min_area = TAB_HEIGHT * 0.5;
    if bottom_tabs {
        // `y` is the top of the last row.
        let consumed = (input.height - y)
            .max(consumed_button_heights)
            .max(min_area);
        let tabs_start = input.height - consumed - SPACING;
        out.lines
            .push(Rect::new(0.0, tabs_start, input.width, SPACING));
        out.page = Rect::new(0.0, 0.0, input.width, tabs_start.max(0.0));
    } else {
        let y = y.max(consumed_button_heights).max(min_area);
        out.lines.push(Rect::new(0.0, y, input.width, SPACING));
        let top = y + SPACING;
        out.page = Rect::new(0.0, top, input.width, (input.height - top).max(0.0));
    }
    out
}

/// `layoutWrappedLine`: with `growWrappedNotebookLines`, the tabs of a
/// full row share its free space.
fn grow_line(line: &mut [Rect], left: f32, right: f32, grow: bool) {
    if line.is_empty() || !grow {
        return;
    }
    let used: f32 = line.iter().map(|r| r.w + TAB_SPACER).sum();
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
        x += rect.w + TAB_SPACER;
    }
}

/// `performVerticalLayout`.
fn vertical(input: &LayoutInput) -> NotebookLayout {
    let right_tabs = input.location == TabLocation::Right;
    let left = SPACING;
    let right = input.width - SPACING;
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
            out.buttons.push(Rect::new(x, 0.0, *w, TAB_HEIGHT - 1.0));
        }
        out.buttons.reverse();
        consumed_button_widths = right - x;
        x = right;
    } else {
        x = left;
        for w in input.buttons {
            out.buttons.push(Rect::new(x, 0.0, *w, TAB_HEIGHT - 1.0));
            x += w;
        }
        consumed_button_widths = x;
        x = left;
    }

    let top = if input.buttons.is_empty() {
        0.0
    } else {
        TAB_HEIGHT + SPACING
    } + TAB_SPACER;
    let per_column = ((input.height - top) / (TAB_HEIGHT + TAB_SPACER)).floor() as usize;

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
                largest = largest.max(ADD_BUTTON);
                largest = if right_tabs {
                    largest.max(consumed_button_widths - (right - x))
                } else {
                    largest.max(consumed_button_widths - x)
                };
            }
            if right_tabs {
                x -= largest;
                if col != 0 {
                    x -= SPACING;
                }
            }
            let mut y = top;
            for rect in &mut out.tabs[start.min(end)..end] {
                *rect = Rect::new(x, y, largest, TAB_HEIGHT);
                y += TAB_HEIGHT + TAB_SPACER;
            }
            if last_column {
                out.add_button = Some(Rect::new(x, y, ADD_BUTTON, ADD_BUTTON));
            }
            if !right_tabs {
                x += largest + SPACING;
            }
        }
    }

    let min_area = TAB_HEIGHT * 0.5;
    let line_offset;
    if right_tabs {
        x -= SPACING;
        let consumed = (right - x).max(consumed_button_widths).max(min_area);
        let tabs_start = right - consumed;
        line_offset = tabs_start;
        out.page = Rect::new(0.0, 0.0, tabs_start.max(0.0), input.height);
    } else {
        let x = x.max(consumed_button_widths).max(min_area);
        line_offset = x - SPACING;
        out.page = Rect::new(x, 0.0, (input.width - x).max(0.0), input.height);
    }
    // Notebook::paintEvent: under the buttons, then down the side.
    if !input.buttons.is_empty() {
        if right_tabs {
            out.lines.push(Rect::new(
                line_offset,
                TAB_HEIGHT,
                input.width - line_offset,
                SPACING,
            ));
        } else {
            out.lines
                .push(Rect::new(0.0, TAB_HEIGHT, line_offset, SPACING));
        }
    }
    out.lines
        .push(Rect::new(line_offset, 0.0, SPACING, input.height));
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
        let m = NameMargins::new(false, true);
        assert_eq!((m.left, m.right), (4.0, 18.0));
        // Where the name starts, centered between the margins.
        let start = |tab: f32, name: f32| {
            let left = m.centered_left(tab, name);
            left + (tab - left - m.right - name) / 2.0
        };
        // Any tab at least as wide as asked for has it in the middle.
        for tab in [50.0 + m.centered_extra(), 100.0, 150.0] {
            assert_eq!(start(tab, 50.0), (tab - 50.0) / 2.0);
        }
        // Too long for that: it ends where the close button starts.
        assert_eq!(start(150.0, 120.0), 150.0 - 18.0 - 120.0);
        // Cut at the end: it starts at the usual margin.
        assert_eq!(m.centered_left(150.0, 200.0), 4.0);
        // Without a close button both sides are the same already.
        let m = NameMargins::new(false, false);
        assert_eq!(m.centered_left(100.0, 50.0), 4.0);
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

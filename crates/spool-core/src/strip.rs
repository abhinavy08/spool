//! The model: an endless horizontal strip of columns seen through a scrolling viewport.
//! It knows nothing about real windows; [`crate::Engine`] keeps those in step with it.

use std::collections::HashMap;

use crate::geometry::WindowId;
use crate::layout::count;

/// How wide a column is: a share of the viewport, or a fixed pixel width (what a
/// column gets when the user resizes its window by hand).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnWidth {
    Fraction(f64),
    Pixels(f64),
}

/// Where [`Strip::insert`] puts a new column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    AfterFocused,
    End,
    /// At this column index (clamped to the end).
    At(usize),
}

/// Whether [`Strip::insert`] moves focus to the new column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Take,
    Keep,
}

/// One column of the strip: one or more windows stacked top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    windows: Vec<WindowId>,
    focused_row: usize,
    width: ColumnWidth,
    /// The width to return to when full width is toggled off.
    width_before_full: Option<ColumnWidth>,
    /// Each stacked window's share of the column's height, relative to the
    /// others. Windows not listed count 1, so a stack starts out even.
    heights: HashMap<WindowId, f64>,
}

/// The smallest share of a column's height a stacked window can be given.
const MIN_ROW_SHARE: f64 = 0.1;

impl Column {
    pub fn new(windows: Vec<WindowId>, width: ColumnWidth) -> Self {
        Self {
            windows,
            focused_row: 0,
            width,
            width_before_full: None,
            heights: HashMap::new(),
        }
    }

    pub fn windows(&self) -> &[WindowId] {
        &self.windows
    }

    pub fn width(&self) -> ColumnWidth {
        self.width
    }

    pub fn focused_row(&self) -> usize {
        self.focused_row
    }

    pub fn focused_window(&self) -> Option<WindowId> {
        self.windows.get(self.focused_row).copied()
    }

    pub fn is_full_width(&self) -> bool {
        self.width_before_full.is_some()
    }

    /// How the column's height splits between its windows, top to bottom:
    /// shares that add up to 1.
    pub fn row_shares(&self) -> Vec<f64> {
        let weights: Vec<f64> = self
            .windows
            .iter()
            .map(|w| self.heights.get(w).copied().unwrap_or(1.0))
            .collect();
        let total: f64 = weights.iter().sum();
        weights.iter().map(|w| w / total).collect()
    }

    /// Gives one row `share` of the height, clamped so every row keeps at
    /// least [`MIN_ROW_SHARE`]; the others keep their proportions. Returns
    /// false when nothing changed.
    fn set_row_share(&mut self, row: usize, share: f64) -> bool {
        let shares = self.row_shares();
        let n = shares.len();
        let Some(&current) = shares.get(row).filter(|_| n > 1) else {
            return false;
        };
        let rest = (1.0 - MIN_ROW_SHARE * count(n - 1)).max(MIN_ROW_SHARE);
        let share = share.clamp(MIN_ROW_SHARE, rest);
        if (share - current).abs() < 1e-6 {
            return false;
        }
        // `current` < 1 because n > 1 and every share is positive.
        let others = (1.0 - share) / (1.0 - current);
        self.heights = self
            .windows
            .iter()
            .zip(shares)
            .enumerate()
            .map(|(i, (&w, s))| (w, if i == row { share } else { s * others }))
            .collect();
        true
    }

    fn remove_row(&mut self, row: usize) {
        let gone = self.windows.remove(row);
        self.heights.remove(&gone);
        if row < self.focused_row || (row == self.focused_row && row > 0) {
            self.focused_row -= 1;
        }
        self.focused_row = self.focused_row.min(self.windows.len().saturating_sub(1));
    }

    fn set_width(&mut self, width: ColumnWidth) {
        self.width = width;
        self.width_before_full = None;
    }
}

/// The whole tiling state of one display.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Strip {
    columns: Vec<Column>,
    focused: usize,
    /// Left edge of the viewport in strip coordinates: pixels from the first column's left edge.
    pub viewport_x: f64,
}

impl Strip {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    pub fn focused_index(&self) -> usize {
        self.focused
    }

    pub fn focused_column(&self) -> Option<&Column> {
        self.columns.get(self.focused)
    }

    pub fn focused_window(&self) -> Option<WindowId> {
        self.focused_column().and_then(Column::focused_window)
    }

    pub fn windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.columns.iter().flat_map(|c| c.windows.iter().copied())
    }

    /// `(column, row)` of a window.
    pub fn location(&self, window: WindowId) -> Option<(usize, usize)> {
        self.columns.iter().enumerate().find_map(|(c, col)| {
            col.windows
                .iter()
                .position(|&w| w == window)
                .map(|r| (c, r))
        })
    }

    pub fn contains(&self, window: WindowId) -> bool {
        self.location(window).is_some()
    }

    // ---- adding and removing ----

    /// Adds `window` as a new single-window column. Does nothing if it is already here.
    pub fn insert(&mut self, window: WindowId, width: ColumnWidth, slot: Slot, focus: Focus) {
        if self.contains(window) {
            return;
        }
        let index = match slot {
            Slot::AfterFocused if !self.columns.is_empty() => self.focused + 1,
            Slot::AfterFocused | Slot::End => self.columns.len(),
            Slot::At(index) => index.min(self.columns.len()),
        };
        self.columns.insert(index, Column::new(vec![window], width));
        if focus == Focus::Take || self.columns.len() == 1 {
            self.focused = index;
        } else if index <= self.focused {
            self.focused += 1;
        }
    }

    /// Adds `window` to the bottom of the column holding `anchor`. Returns false
    /// (and does nothing) if `anchor` isn't here or `window` already is.
    pub fn stack_onto(&mut self, window: WindowId, anchor: WindowId, focus: Focus) -> bool {
        let Some((c, _)) = self.location(anchor).filter(|_| !self.contains(window)) else {
            return false;
        };
        let column = &mut self.columns[c];
        column.windows.push(window);
        if focus == Focus::Take {
            column.focused_row = column.windows.len() - 1;
            self.focused = c;
        }
        true
    }

    /// Appends whole columns at the right end, skipping windows already here.
    pub fn append_columns(&mut self, incoming: impl IntoIterator<Item = Column>) {
        for column in incoming {
            let fresh: Vec<_> = column
                .windows
                .iter()
                .copied()
                .filter(|&w| !self.contains(w))
                .collect();
            if !fresh.is_empty() {
                self.columns.push(Column::new(fresh, column.width));
            }
        }
    }

    /// Removes a window; an emptied column goes too and focus moves to its left neighbour.
    pub fn remove(&mut self, window: WindowId) -> bool {
        let Some((c, r)) = self.location(window) else {
            return false;
        };
        self.columns[c].remove_row(r);
        if self.columns[c].windows.is_empty() {
            self.columns.remove(c);
            if c < self.focused || (c == self.focused && c > 0) {
                self.focused -= 1;
            }
            self.focused = self.focused.min(self.columns.len().saturating_sub(1));
        }
        true
    }

    // ---- focus ----

    /// Focuses a window. Returns whether focus moved.
    pub fn focus(&mut self, window: WindowId) -> bool {
        let Some((c, r)) = self.location(window) else {
            return false;
        };
        let changed = c != self.focused || r != self.columns[c].focused_row;
        self.focused = c;
        self.columns[c].focused_row = r;
        changed
    }

    pub fn focus_column(&mut self, index: usize) -> bool {
        if index >= self.columns.len() || index == self.focused {
            return false;
        }
        self.focused = index;
        true
    }

    pub fn focus_left(&mut self) -> bool {
        self.focused
            .checked_sub(1)
            .is_some_and(|i| self.focus_column(i))
    }

    pub fn focus_right(&mut self) -> bool {
        self.focus_column(self.focused + 1)
    }

    pub fn focus_first(&mut self) -> bool {
        self.focus_column(0)
    }

    pub fn focus_last(&mut self) -> bool {
        self.columns
            .len()
            .checked_sub(1)
            .is_some_and(|i| self.focus_column(i))
    }

    pub fn focus_up(&mut self) -> bool {
        match self.columns.get_mut(self.focused) {
            Some(col) if col.focused_row > 0 => {
                col.focused_row -= 1;
                true
            }
            _ => false,
        }
    }

    pub fn focus_down(&mut self) -> bool {
        match self.columns.get_mut(self.focused) {
            Some(col) if col.focused_row + 1 < col.windows.len() => {
                col.focused_row += 1;
                true
            }
            _ => false,
        }
    }

    // ---- moving ----

    pub fn move_column_left(&mut self) -> bool {
        if self.focused == 0 || self.focused >= self.columns.len() {
            return false;
        }
        self.columns.swap(self.focused, self.focused - 1);
        self.focused -= 1;
        true
    }

    pub fn move_column_right(&mut self) -> bool {
        if self.focused + 1 >= self.columns.len() {
            return false;
        }
        self.columns.swap(self.focused, self.focused + 1);
        self.focused += 1;
        true
    }

    pub fn move_window_up(&mut self) -> bool {
        match self.columns.get_mut(self.focused) {
            Some(col) if col.focused_row > 0 => {
                col.windows.swap(col.focused_row, col.focused_row - 1);
                col.focused_row -= 1;
                true
            }
            _ => false,
        }
    }

    pub fn move_window_down(&mut self) -> bool {
        match self.columns.get_mut(self.focused) {
            Some(col) if col.focused_row + 1 < col.windows.len() => {
                col.windows.swap(col.focused_row, col.focused_row + 1);
                col.focused_row += 1;
                true
            }
            _ => false,
        }
    }

    /// Moves the focused window to the bottom of the column on its left.
    pub fn consume_into_left(&mut self) -> bool {
        let c = self.focused;
        if c == 0 {
            return false;
        }
        let Some(window) = self.columns.get(c).and_then(Column::focused_window) else {
            return false;
        };
        let row = self.columns[c].focused_row;
        self.columns[c].remove_row(row);
        let left = &mut self.columns[c - 1];
        left.windows.push(window);
        left.focused_row = left.windows.len() - 1;
        if self.columns[c].windows.is_empty() {
            self.columns.remove(c);
        }
        self.focused = c - 1;
        true
    }

    /// Pulls the focused window out of a stacked column into its own column on the right.
    pub fn expel(&mut self) -> bool {
        let c = self.focused;
        let Some(column) = self.columns.get_mut(c) else {
            return false;
        };
        if column.windows.len() < 2 {
            return false;
        }
        let Some(window) = column.focused_window() else {
            return false;
        };
        let row = column.focused_row;
        column.remove_row(row);
        let width = column.width;
        self.columns.insert(c + 1, Column::new(vec![window], width));
        self.focused = c + 1;
        true
    }

    /// Puts these columns first, left to right, taking their windows out of
    /// wherever they were. Everything else keeps its order after them, and
    /// the focused window stays focused.
    pub fn arrange(&mut self, plan: Vec<(Vec<WindowId>, ColumnWidth)>) {
        let focused = self.focused_window();
        let plan: Vec<(Vec<WindowId>, ColumnWidth)> = plan
            .into_iter()
            .map(|(windows, width)| {
                let here: Vec<WindowId> =
                    windows.into_iter().filter(|&w| self.contains(w)).collect();
                (here, width)
            })
            .filter(|(windows, _)| !windows.is_empty())
            .collect();
        plan.iter()
            .flat_map(|(windows, _)| windows)
            .for_each(|&w| _ = self.remove(w));
        let rest = std::mem::take(&mut self.columns);
        self.columns = plan
            .into_iter()
            .map(|(windows, width)| Column::new(windows, width))
            .chain(rest)
            .collect();
        self.focused = self.focused.min(self.columns.len().saturating_sub(1));
        if let Some(window) = focused {
            self.focus(window);
        }
    }

    // ---- height ----

    /// Grows (or, negative, shrinks) the focused window's share of its
    /// column's height. Returns false when it isn't stacked or can't change.
    pub fn resize_focused_row(&mut self, by: f64) -> bool {
        self.columns.get_mut(self.focused).is_some_and(|col| {
            let row = col.focused_row;
            let current = col.row_shares().get(row).copied().unwrap_or(1.0);
            col.set_row_share(row, current + by)
        })
    }

    /// Gives a stacked window this share of its column's height (after the
    /// user resized it with the mouse).
    pub fn set_row_share_of(&mut self, window: WindowId, share: f64) -> bool {
        self.location(window)
            .is_some_and(|(c, r)| self.columns[c].set_row_share(r, share))
    }

    // ---- width ----

    pub fn set_focused_width(&mut self, width: ColumnWidth) {
        if let Some(col) = self.columns.get_mut(self.focused) {
            col.set_width(width);
        }
    }

    pub fn set_width_of(&mut self, window: WindowId, width: ColumnWidth) {
        if let Some((c, _)) = self.location(window) {
            self.columns[c].set_width(width);
        }
    }

    pub fn toggle_full_width(&mut self) {
        let Some(col) = self.columns.get_mut(self.focused) else {
            return;
        };
        match col.width_before_full.take() {
            Some(previous) => col.width = previous,
            None => {
                col.width_before_full = Some(col.width);
                col.width = ColumnWidth::Fraction(1.0);
            }
        }
    }
}

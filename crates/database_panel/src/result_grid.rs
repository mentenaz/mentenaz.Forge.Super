//! The workbench's results grid: a `gpui_component` `DataTable` delegate over
//! one [`QueryResult`]. The grid only renders the rows in view, so a large
//! result needs no display cap.

use std::rc::Rc;

use database_backend::QueryResult;
use gpui::{
    App, ClipboardItem, Context, Div, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, ParentElement as _, Pixels, SharedString, Stateful, Styled as _,
    Window, div, px,
};
use gpui_component::{
    ActiveTheme as _,
    menu::{PopupMenu, PopupMenuItem},
    table::{Column, TableDelegate, TableState},
};

/// How many rows are looked at to choose each column's starting width.
const WIDTH_SAMPLE_ROWS: usize = 200;
/// An estimate of one character's width at the grid's text size; columns can
/// be resized by hand when it is off.
const CHARACTER_WIDTH: f32 = 8.;
const CELL_PADDING: f32 = 24.;
const MIN_COLUMN_WIDTH: f32 = 60.;
const MAX_COLUMN_WIDTH: f32 = 420.;
const MAX_RESIZED_WIDTH: f32 = 2000.;

fn column_width(longest_characters: usize) -> Pixels {
    px((longest_characters as f32 * CHARACTER_WIDTH + CELL_PADDING)
        .clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH))
}

/// The row-number column followed by one column per result column.
fn columns_for(result: &QueryResult) -> Vec<Column> {
    let row_number = Column::new("row-number", "#")
        .width(column_width(result.rows.len().to_string().len()))
        .fixed_left()
        .resizable(false)
        .movable(false);
    std::iter::once(row_number)
        .chain(result.columns.iter().enumerate().map(|(index, name)| {
            let longest = result
                .rows
                .iter()
                .take(WIDTH_SAMPLE_ROWS)
                .filter_map(|row| row.get(index))
                .map(|cell| cell.as_deref().unwrap_or("NULL").chars().count())
                .max()
                .unwrap_or(0)
                .max(name.chars().count());
            Column::new(format!("column-{index}"), name.clone())
                .width(column_width(longest))
                .max_width(px(MAX_RESIZED_WIDTH))
                // Cells are looked up by position, so columns stay in place.
                .movable(false)
        }))
        .collect()
}

#[derive(Default)]
pub(crate) struct ResultGrid {
    columns: Vec<Column>,
    result: Rc<QueryResult>,
    /// The column of the cell last right-clicked, for the row's menu.
    menu_column: Option<usize>,
}

impl ResultGrid {
    pub(crate) fn set_result(&mut self, result: Rc<QueryResult>) {
        self.columns = columns_for(&result);
        self.result = result;
        self.menu_column = None;
    }

    /// A cell's value as copied: exactly as returned, `NULL` spelled out. The
    /// row-number column is not part of the result.
    fn cell_copy(&self, row_ix: usize, col_ix: usize) -> Option<String> {
        let index = col_ix.checked_sub(1)?;
        let cell = self.result.rows.get(row_ix)?.get(index)?;
        Some(cell.as_deref().unwrap_or("NULL").to_string())
    }

    /// A row as one tab-separated line, which pastes into a spreadsheet as
    /// cells. Tabs and line breaks inside a value become spaces.
    pub(crate) fn row_copy(&self, row_ix: usize) -> Option<String> {
        let row = self.result.rows.get(row_ix)?;
        Some(
            row.iter()
                .map(|cell| {
                    cell.as_deref()
                        .unwrap_or("NULL")
                        .replace(['\t', '\r', '\n'], " ")
                })
                .collect::<Vec<_>>()
                .join("\t"),
        )
    }

    /// The cell's value, `None` for SQL `NULL`. Column 0 is the row number,
    /// which is not part of the result.
    fn value(&self, row_ix: usize, col_ix: usize) -> Option<&str> {
        let index = col_ix.checked_sub(1)?;
        self.result.rows.get(row_ix)?.get(index)?.as_deref()
    }

    fn text(&self, row_ix: usize, col_ix: usize) -> SharedString {
        if col_ix == 0 {
            return (row_ix + 1).to_string().into();
        }
        match self.value(row_ix, col_ix) {
            // A cell is one line high.
            Some(value) => value.replace(['\r', '\n'], " ").into(),
            None => "NULL".into(),
        }
    }
}

impl TableDelegate for ResultGrid {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.result.rows.len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        self.columns.get(col_ix).cloned().unwrap_or_default()
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        // Runs before the clicked cell records its column, so a click beside
        // the cells does not leave the previous one behind.
        div()
            .id(("row", row_ix))
            .capture_any_mouse_down(cx.listener(|table, event: &MouseDownEvent, _, _| {
                if event.button == MouseButton::Right {
                    table.delegate_mut().menu_column = None;
                }
            }))
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        mut menu: PopupMenu,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let cell = self
            .menu_column
            .and_then(|col_ix| self.cell_copy(row_ix, col_ix));
        let row = self.row_copy(row_ix);
        for (label, text) in [("Copy cell", cell), ("Copy row", row)] {
            if let Some(text) = text {
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }));
            }
        }
        menu
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        // The theme's heading colour is too faint to read on this background.
        div()
            .w_full()
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(cx.theme().foreground)
            .child(self.column(col_ix, cx).name)
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let muted = col_ix == 0 || self.value(row_ix, col_ix).is_none();
        let mut cell = div()
            .id(("result-cell", col_ix))
            .size_full()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |table, _, _, _| {
                    table.delegate_mut().menu_column = Some(col_ix);
                }),
            )
            .truncate()
            .child(self.text(row_ix, col_ix));
        if muted {
            cell = cell.text_color(cx.theme().muted_foreground);
        }
        cell
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        Some(self.text(row_ix, col_ix))
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _cx: &App) -> String {
        self.text(row_ix, col_ix).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result() -> QueryResult {
        QueryResult {
            columns: vec!["id".to_string(), "note".to_string()],
            rows: vec![
                vec![Some("1".to_string()), Some("two\nlines".to_string())],
                vec![Some("2".to_string()), None],
            ],
            rows_affected: None,
            exec_ms: 0,
            truncated: false,
        }
    }

    #[test]
    fn a_row_number_column_comes_first() {
        let mut grid = ResultGrid::default();
        grid.set_result(Rc::new(result()));
        assert_eq!(grid.columns.len(), 3);
        assert_eq!(grid.text(0, 0).as_ref(), "1");
        assert_eq!(grid.text(0, 1).as_ref(), "1");
        assert_eq!(grid.text(1, 0).as_ref(), "2");
    }

    #[test]
    fn cells_show_null_and_stay_on_one_line() {
        let mut grid = ResultGrid::default();
        grid.set_result(Rc::new(result()));
        assert_eq!(grid.text(0, 2).as_ref(), "two lines");
        assert_eq!(grid.text(1, 2).as_ref(), "NULL");
        assert_eq!(grid.value(1, 2), None);
    }

    #[test]
    fn cells_and_rows_are_copied_as_returned() {
        let mut grid = ResultGrid::default();
        grid.set_result(Rc::new(result()));
        assert_eq!(grid.cell_copy(0, 2).as_deref(), Some("two\nlines"));
        assert_eq!(grid.cell_copy(1, 2).as_deref(), Some("NULL"));
        assert_eq!(grid.cell_copy(0, 0), None);
        assert_eq!(grid.row_copy(0).as_deref(), Some("1\ttwo lines"));
        assert_eq!(grid.row_copy(9), None);
    }

    #[test]
    fn column_widths_are_bounded() {
        assert_eq!(column_width(0), px(MIN_COLUMN_WIDTH));
        assert_eq!(column_width(10_000), px(MAX_COLUMN_WIDTH));
    }
}

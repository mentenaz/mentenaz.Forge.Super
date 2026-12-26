//! One row of the schema tree, shared by the explorer and the workbench: a
//! disclosure arrow only where something opens, an icon for what the row is,
//! and its type (or an index's columns) muted on the right.
//!
//! The row design follows Kestrel's object explorer
//! (<https://github.com/sequester0/kestrel>, MIT/Apache-2.0).

use database_backend::{ColumnInfo, TableInfo, ViewInfo};
use gpui::{
    App, Div, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use gpui_component::{
    ActiveTheme as _, Icon, Sizable as _, Size, h_flex, list::ListItem, tooltip::Tooltip,
    tree::TreeEntry,
};
use gpui_component_assets::IconName;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Table,
    View,
    PrimaryKeyColumn,
    ForeignKeyColumn,
    Column,
    PrimaryKeyIndex,
    Index,
}

#[derive(Debug)]
struct RowInfo {
    kind: RowKind,
    name: String,
    /// The number of columns of a table or view.
    column_count: Option<usize>,
    tag: Option<&'static str>,
    detail: Option<String>,
    tooltip: String,
}

fn object_row(kind: RowKind, name: &str, column_count: usize) -> RowInfo {
    let noun = if kind == RowKind::View {
        "view"
    } else {
        "table"
    };
    RowInfo {
        kind,
        name: name.to_string(),
        column_count: Some(column_count),
        tag: None,
        detail: None,
        tooltip: format!("{name}: {noun}, {column_count} columns"),
    }
}

fn column_row(column: &ColumnInfo, foreign_key: Option<String>) -> RowInfo {
    let kind = if column.primary_key {
        RowKind::PrimaryKeyColumn
    } else if foreign_key.is_some() {
        RowKind::ForeignKeyColumn
    } else {
        RowKind::Column
    };
    let mut tooltip = format!("{}: {}", column.name, column.type_name);
    if column.primary_key {
        tooltip.push_str(", primary key");
    }
    if !column.nullable {
        tooltip.push_str(", not null");
    }
    if let Some(target) = foreign_key {
        tooltip.push_str(", references ");
        tooltip.push_str(&target);
    }
    RowInfo {
        kind,
        name: column.name.clone(),
        column_count: None,
        tag: None,
        detail: Some(column.type_name.clone()),
        tooltip,
    }
}

/// What the tree item `id` stands for. Ids are built by `schema_tree_items`:
/// `table`, `table::column`, `table::idx::index`, `view::view` and
/// `view::view::column`.
fn row_info(id: &str, tables: &[TableInfo], views: &[ViewInfo]) -> Option<RowInfo> {
    if let Some(rest) = id.strip_prefix("view::") {
        let (view_name, column_name) = match rest.split_once("::") {
            Some((view, column)) => (view, Some(column)),
            None => (rest, None),
        };
        let view = views.iter().find(|view| view.name == view_name)?;
        return match column_name {
            Some(name) => view
                .columns
                .iter()
                .find(|column| column.name == name)
                .map(|column| column_row(column, None)),
            None => Some(object_row(RowKind::View, &view.name, view.columns.len())),
        };
    }

    let (table_name, child) = match id.split_once("::") {
        Some((table, child)) => (table, Some(child)),
        None => (id, None),
    };
    let table = tables.iter().find(|table| table.name == table_name)?;
    let Some(child) = child else {
        return Some(object_row(RowKind::Table, &table.name, table.columns.len()));
    };

    if let Some(index_name) = child.strip_prefix("idx::") {
        let index = table
            .indexes
            .iter()
            .find(|index| index.name == index_name)?;
        let primary_key_columns = table.columns.iter().filter(|column| column.primary_key);
        let primary = index.unique
            && !index.columns.is_empty()
            && index.columns.len() == primary_key_columns.clone().count()
            && primary_key_columns
                .into_iter()
                .all(|column| index.columns.contains(&column.name));
        let (kind, tag) = match (primary, index.unique) {
            (true, _) => (RowKind::PrimaryKeyIndex, Some("PK")),
            (false, true) => (RowKind::Index, Some("UQ")),
            (false, false) => (RowKind::Index, None),
        };
        let columns = index.columns.join(", ");
        let unique = if index.unique { "unique " } else { "" };
        return Some(RowInfo {
            kind,
            name: index.name.clone(),
            column_count: None,
            tag,
            tooltip: format!("{}: {unique}index on {columns}", index.name),
            detail: Some(columns),
        });
    }

    let column = table.columns.iter().find(|column| column.name == child)?;
    let foreign_key = table
        .foreign_keys
        .iter()
        .find(|key| key.from_column == column.name)
        .map(|key| format!("{}.{}", key.to_table, key.to_column));
    Some(column_row(column, foreign_key))
}

/// A fixed-width slot, so names line up whether or not a row has an arrow or
/// an icon.
fn slot() -> Div {
    div()
        .w(px(14.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
}

pub(crate) fn schema_tree_row(
    ix: usize,
    entry: &TreeEntry,
    is_selected: bool,
    tables: &[TableInfo],
    views: &[ViewInfo],
    cx: &App,
) -> ListItem {
    let item = ListItem::new(ix)
        .selected(is_selected)
        .pl(px(6. + 12. * entry.depth() as f32))
        .pr(px(4.));
    let Some(info) = row_info(entry.item().id.as_str(), tables, views) else {
        return item.child(div().text_sm().child(entry.item().label.clone()));
    };

    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let icon = |name: IconName, color| Icon::new(name).with_size(Size::XSmall).text_color(color);

    let mut arrow = slot();
    if entry.is_folder() {
        let name = if entry.is_expanded() {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        arrow = arrow.child(icon(name, muted));
    }
    let marker = match info.kind {
        RowKind::Table => Some(icon(IconName::Table, muted)),
        RowKind::View => Some(icon(IconName::Eye, muted)),
        RowKind::PrimaryKeyColumn | RowKind::PrimaryKeyIndex => {
            Some(icon(IconName::KeyRound, theme.primary))
        }
        RowKind::ForeignKeyColumn => Some(icon(IconName::Link, theme.info)),
        RowKind::Index => Some(icon(IconName::Layers, muted)),
        RowKind::Column => None,
    };

    let mut row = h_flex()
        .id(("schema-row", ix))
        .w_full()
        .min_w_0()
        .items_center()
        .gap_1p5()
        .child(arrow)
        .child(marker.map_or_else(slot, |marker| slot().child(marker)))
        .child(div().min_w_0().truncate().text_sm().child(info.name));
    if let Some(count) = info.column_count {
        row = row.child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(muted)
                .child(count.to_string()),
        );
    }
    if let Some(tag) = info.tag {
        row = row.child(
            div()
                .flex_shrink_0()
                .px(px(4.))
                .rounded(px(4.))
                .bg(theme.secondary)
                .text_xs()
                .text_color(muted)
                .child(tag),
        );
    }
    if let Some(detail) = info.detail {
        row = row.child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .text_color(muted)
                .child(detail),
        );
    }
    let tooltip = info.tooltip;
    item.child(
        row.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use database_backend::{ForeignKey, IndexInfo};

    fn column(name: &str, primary_key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.to_string(),
            type_name: "integer".to_string(),
            nullable: !primary_key,
            primary_key,
        }
    }

    fn sales() -> TableInfo {
        TableInfo {
            name: "sales".to_string(),
            columns: vec![
                column("id", true),
                column("book_id", false),
                column("quantity", false),
            ],
            foreign_keys: vec![ForeignKey {
                from_column: "book_id".to_string(),
                to_table: "books".to_string(),
                to_column: "id".to_string(),
            }],
            indexes: vec![
                IndexInfo {
                    name: "sales_pkey".to_string(),
                    columns: vec!["id".to_string()],
                    unique: true,
                },
                IndexInfo {
                    name: "sales_book".to_string(),
                    columns: vec!["book_id".to_string()],
                    unique: false,
                },
            ],
        }
    }

    fn info(id: &str) -> RowInfo {
        row_info(id, &[sales()], &[]).expect("row")
    }

    #[test]
    fn columns_are_marked_by_their_keys() {
        assert_eq!(info("sales::id").kind, RowKind::PrimaryKeyColumn);
        assert_eq!(info("sales::book_id").kind, RowKind::ForeignKeyColumn);
        assert_eq!(info("sales::quantity").kind, RowKind::Column);
        assert_eq!(
            info("sales::book_id").tooltip,
            "book_id: integer, references books.id"
        );
    }

    #[test]
    fn the_primary_key_index_is_told_apart() {
        assert_eq!(info("sales::idx::sales_pkey").tag, Some("PK"));
        let other = info("sales::idx::sales_book");
        assert_eq!(other.kind, RowKind::Index);
        assert_eq!(other.tag, None);
        assert_eq!(other.detail.as_deref(), Some("book_id"));
    }

    #[test]
    fn tables_and_views_count_their_columns() {
        assert_eq!(info("sales").column_count, Some(3));
        let view = ViewInfo {
            name: "totals".to_string(),
            columns: vec![column("total", false)],
            definition: String::new(),
        };
        let row = row_info("view::totals", &[], std::slice::from_ref(&view)).expect("view");
        assert_eq!(row.kind, RowKind::View);
        assert_eq!(row.column_count, Some(1));
        assert!(row_info("view::totals::total", &[], &[view]).is_some());
        assert!(row_info("missing", &[], &[]).is_none());
    }
}

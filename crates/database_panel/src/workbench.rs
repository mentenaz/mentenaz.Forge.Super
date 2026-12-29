//! The SQL workbench: a schema tree (left, the same tree the explorer uses,
//! plus a right-click context menu that inserts ready-made statements) and
//! an `Editor` + Run button above a results grid (right), with a draggable
//! splitter between the two.
//!
//! `WorkbenchTab` is a real **workspace `Item`**, opened via
//! `workbench::open` into the active pane — a genuine tab in the main editor
//! area, the same pattern `npm_manager_panel` uses (`workspace::Item` +
//! `workspace.add_item_to_active_pane`), not a view swapped inside the
//! bottom-dock `DatabasePanel`. `WorkbenchTab` itself is a thin shell: it
//! holds a strong `Entity<DatabasePanel>` + the `SchemaKey` it's for, and
//! delegates all rendering back to `DatabasePanel::render_workbench_body` —
//! the actual state (`WorkbenchState`: editor, results, history) still lives
//! on `DatabasePanel`, one per `(connection, database)`, so it isn't lost if
//! the tab is closed and reopened.
//!
//! The editor is `gpui_component`'s code editor. Completion comes from
//! `crate::sql_completion` (keywords, functions, snippets, tables and the
//! columns of referenced tables), reading a catalog that is replaced whenever
//! the schema is (re)fetched.

use std::cell::RefCell;
use std::rc::Rc;

use database_backend::drivers::oracle;
use database_backend::{ConnectionId, DbType, QueryResult};
use gpui::{
    App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, PromptLevel,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    div, prelude::FluentBuilder as _, px, relative,
};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName as GIconName, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, InputEditsEvent, InputEvent},
    label::Label,
    menu::PopupMenuItem,
    resizable::{h_resizable, resizable_panel, v_resizable},
    spinner::Spinner,
    table::{DataTable, TableState},
    tree::{TreeState, tree},
    v_flex,
};
use workspace::{Item, Workspace};

use crate::result_grid::ResultGrid;
use crate::sensitive_sql::contains_password;
use crate::sql_completion::{self, Catalog, SnippetRewind, SqlCompletionProvider};
use crate::sql_format::format_sql;
use crate::sql_guard::{self, Dialect};
use crate::sql_highlight::SqlHighlighter;
use crate::sql_snippets::SqlDialect;
use crate::sql_statements::{script_statements, statement_at};
use crate::sql_types::{ColumnMeta, TableRef};
use crate::tree_row::schema_tree_row;
use database_backend::CancellationToken;
use gpui::TaskExt as _;

use crate::{CopyResultRow, DatabasePanel, FormatSql, SchemaKey, SchemaState};

/// The largest script the workbench editor is asked to hold.
const MAX_SQL_FILE_BYTES: u64 = 2 * 1024 * 1024;

fn read_sql_file(path: &std::path::Path) -> Result<String, String> {
    let size = std::fs::metadata(path)
        .map_err(|error| error.to_string())?
        .len();
    if size > MAX_SQL_FILE_BYTES {
        return Err("The file is larger than 2 MB, which is too large for the editor.".into());
    }
    decode_sql_file(std::fs::read(path).map_err(|error| error.to_string())?)
}

/// UTF-8, or the UTF-16 that SQL Server Management Studio can save scripts as.
fn decode_sql_file(bytes: Vec<u8>) -> Result<String, String> {
    let not_text = || "The file is not UTF-8 or UTF-16 text.".to_string();
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, rest) = bytes.as_chunks::<2>();
        if !rest.is_empty() {
            return Err(not_text());
        }
        String::from_utf16(&pairs.iter().map(|pair| unit(*pair)).collect::<Vec<_>>())
            .map_err(|_| not_text())
    };
    let text = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, u16::from_le_bytes)?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, u16::from_be_bytes)?
    } else {
        let mut text = String::from_utf8(bytes).map_err(|_| not_text())?;
        if text.starts_with('\u{feff}') {
            text.remove(0);
        }
        text
    };
    if text.contains('\0') {
        return Err(not_text());
    }
    Ok(text.replace("\r\n", "\n"))
}

fn sql_string_literal(value: &str) -> String {
    let mut literal = String::with_capacity(value.len() + 2);
    literal.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            literal.push('\'');
        }
        literal.push(ch);
    }
    literal.push('\'');
    literal
}

fn sql_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn serialize_query_result_as_sql(result: &QueryResult) -> String {
    if result.columns.is_empty() {
        return String::new();
    }

    let identifiers = result
        .columns
        .iter()
        .map(|column| sql_identifier(column))
        .collect::<Vec<_>>();

    if result.rows.is_empty() {
        let values = identifiers
            .iter()
            .map(|identifier| format!("NULL AS {identifier}"))
            .collect::<Vec<_>>()
            .join(", ");
        return format!("SELECT {values} WHERE 1 = 0;\n");
    }

    let mut sql = String::new();
    for (row_index, row) in result.rows.iter().enumerate() {
        if row_index > 0 {
            sql.push_str("\nUNION ALL\n");
        }
        sql.push_str("SELECT ");
        for (column_index, identifier) in identifiers.iter().enumerate() {
            if column_index > 0 {
                sql.push_str(", ");
            }
            let value = row.get(column_index).and_then(|value| value.as_deref());
            match value {
                Some(value) => sql.push_str(&sql_string_literal(value)),
                None => sql.push_str("NULL"),
            }
            if row_index == 0 {
                sql.push_str(" AS ");
                sql.push_str(identifier);
            }
        }
    }
    sql.push_str(";\n");
    sql
}

fn serialize_query_result_as_json(result: &QueryResult) -> String {
    let rows = result
        .rows
        .iter()
        .map(|row| {
            result.columns.iter().enumerate().fold(
                serde_json::Map::new(),
                |mut object, (index, column)| {
                    object.insert(column.clone(), row.get(index).cloned().flatten().into());
                    object
                },
            )
        })
        .collect::<Vec<_>>();
    serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".to_string())
}

/// One field as RFC 4180 writes it.
fn csv_field(value: &str) -> std::borrow::Cow<'_, str> {
    if value.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\"")).into()
    } else {
        value.into()
    }
}

/// The tab to open after a run: the failure, else the last rows returned,
/// else the last statement.
fn first_to_show(outcomes: &[Result<Rc<QueryResult>, String>]) -> usize {
    outcomes
        .iter()
        .position(Result::is_err)
        .or_else(|| {
            outcomes
                .iter()
                .rposition(|outcome| matches!(outcome, Ok(result) if !result.columns.is_empty()))
        })
        .unwrap_or(outcomes.len().saturating_sub(1))
}

fn outcome_label(index: usize, outcome: &Result<Rc<QueryResult>, String>) -> String {
    let summary = match outcome {
        Err(_) => "error".to_string(),
        Ok(result) => match result.rows_affected {
            Some(count) => format!("{count} affected"),
            None if result.truncated => format!("{}+ rows", result.rows.len()),
            None => format!("{} row(s)", result.rows.len()),
        },
    };
    format!("{}: {summary}", index + 1)
}

/// Says where a script stopped; a single statement's error stands alone.
fn statement_error(message: String, index: usize, total: usize) -> String {
    if total < 2 {
        return message;
    }
    let rest = if index + 1 < total {
        " The statements after it were not run."
    } else {
        ""
    };
    format!(
        "{message}\n\nStatement {} of {total} failed.{rest}",
        index + 1
    )
}

/// A header line and one line per row; `NULL` is an empty field.
fn serialize_query_result_as_csv(result: &QueryResult) -> String {
    let mut csv = String::new();
    let header = result.columns.iter().map(|name| csv_field(name));
    csv.push_str(&header.collect::<Vec<_>>().join(","));
    csv.push_str("\r\n");
    for row in &result.rows {
        let fields = row
            .iter()
            .map(|cell| csv_field(cell.as_deref().unwrap_or_default()));
        csv.push_str(&fields.collect::<Vec<_>>().join(","));
        csv.push_str("\r\n");
    }
    csv
}

fn export_text(content: String, suggested_name: &str, cx: &mut App) {
    let directory = std::path::PathBuf::default();
    let dialog = cx.prompt_for_new_path(&directory, Some(suggested_name));
    cx.spawn(async move |cx| {
        let path = match dialog.await {
            Ok(Ok(Some(path))) => path,
            Ok(Ok(None)) | Err(_) => return,
            Ok(Err(error)) => {
                log::error!("database_panel: failed to open export dialog: {error}");
                return;
            }
        };
        if let Err(error) = cx
            .background_spawn(async move { std::fs::write(path, content) })
            .await
        {
            log::error!("database_panel: failed to write exported query result: {error}");
        }
    })
    .detach();
}

/// Words that cannot stand as a bare name in at least one of the databases.
const RESERVED_WORDS: &[&str] = &[
    "all",
    "and",
    "any",
    "as",
    "asc",
    "between",
    "by",
    "case",
    "check",
    "column",
    "comment",
    "create",
    "cross",
    "database",
    "date",
    "default",
    "delete",
    "desc",
    "distinct",
    "drop",
    "else",
    "end",
    "exists",
    "for",
    "from",
    "full",
    "function",
    "grant",
    "group",
    "having",
    "in",
    "index",
    "inner",
    "insert",
    "into",
    "is",
    "join",
    "key",
    "left",
    "level",
    "like",
    "limit",
    "not",
    "null",
    "offset",
    "on",
    "option",
    "or",
    "order",
    "outer",
    "primary",
    "procedure",
    "references",
    "right",
    "row",
    "rows",
    "schema",
    "select",
    "set",
    "size",
    "table",
    "then",
    "to",
    "trigger",
    "union",
    "update",
    "user",
    "using",
    "values",
    "view",
    "when",
    "where",
    "with",
];

/// One name as a menu query writes it: quoted when `db_type` would not read it
/// as it is stored.
pub(crate) fn sql_name(db_type: DbType, name: &str) -> String {
    let plain_character = |character: char| match db_type {
        // Unquoted names are folded to lower case by one and upper by the other.
        DbType::Postgres => character.is_ascii_lowercase(),
        DbType::Oracle => character.is_ascii_uppercase(),
        DbType::MySql | DbType::MsSql | DbType::Sqlite => character.is_ascii_alphabetic(),
    };
    let plain = name.chars().enumerate().all(|(index, character)| {
        plain_character(character) || character == '_' || (index > 0 && character.is_ascii_digit())
    }) && !name.is_empty()
        && !RESERVED_WORDS
            .iter()
            .any(|word| word.eq_ignore_ascii_case(name));
    if plain {
        return name.to_string();
    }
    match db_type {
        DbType::MsSql => format!("[{}]", name.replace(']', "]]")),
        DbType::MySql => format!("`{}`", name.replace('`', "``")),
        DbType::Postgres | DbType::Oracle | DbType::Sqlite => {
            format!("\"{}\"", name.replace('"', "\"\""))
        }
    }
}

/// A table's name as the panel lists it, ready for a menu query. PostgreSQL and
/// SQL Server list `schema.name`; in the others a dot is part of the name.
pub(crate) fn sql_table_name(db_type: DbType, name: &str) -> String {
    match db_type {
        DbType::Postgres | DbType::MsSql => name
            .split('.')
            .map(|part| sql_name(db_type, part))
            .collect::<Vec<_>>()
            .join("."),
        DbType::MySql | DbType::Oracle | DbType::Sqlite => sql_name(db_type, name),
    }
}

/// The query showing the first rows of `from` (a table, or a join), in the
/// words of `db_type`.
pub(crate) fn preview_sql(db_type: DbType, from: &str) -> String {
    match db_type {
        DbType::MsSql => format!("SELECT TOP 100 * FROM {from};"),
        DbType::Oracle => format!("SELECT * FROM {from} FETCH FIRST 100 ROWS ONLY;"),
        DbType::Postgres | DbType::MySql | DbType::Sqlite => {
            format!("SELECT * FROM {from} LIMIT 100;")
        }
    }
}

/// How the copy and export tooltips name the rows they hold.
fn copied_rows(kept: usize, truncated: bool) -> String {
    if truncated {
        format!("only the first {kept} result rows")
    } else {
        "all result rows".to_string()
    }
}

fn render_query_result_actions(key: &SchemaKey, result: &QueryResult) -> impl IntoElement {
    let result = Rc::new(result.clone());
    let copy_sql_result = result.clone();
    let copy_json_result = result.clone();
    let export_sql_result = result.clone();
    let export_json_result = result.clone();
    let copy_csv_result = result.clone();
    let export_csv_result = result.clone();
    // A cut result must not be passed on as if it were the whole one.
    let rows = copied_rows(result.rows.len(), result.truncated);

    h_flex()
        .gap_1()
        .flex_shrink_0()
        .child(
            Button::new(format!("workbench-copy-sql-{}-{}", key.0.0, key.1))
                .with_size(Size::Small)
                .compact()
                .icon(GIconName::Copy)
                .label("Copy SQL")
                .tooltip(format!("Copy {rows} as SQL"))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        serialize_query_result_as_sql(copy_sql_result.as_ref()),
                    ));
                }),
        )
        .child(
            Button::new(format!("workbench-copy-json-{}-{}", key.0.0, key.1))
                .with_size(Size::Small)
                .compact()
                .icon(GIconName::Copy)
                .label("Copy JSON")
                .tooltip(format!("Copy {rows} as JSON"))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        serialize_query_result_as_json(copy_json_result.as_ref()),
                    ));
                }),
        )
        .child(
            Button::new(format!("workbench-export-sql-{}-{}", key.0.0, key.1))
                .with_size(Size::Small)
                .compact()
                .icon(GIconName::File)
                .label("Export SQL")
                .tooltip(format!("Export {rows} as SQL"))
                .on_click(move |_, _, cx| {
                    export_text(
                        serialize_query_result_as_sql(export_sql_result.as_ref()),
                        "query-results.sql",
                        cx,
                    );
                }),
        )
        .child(
            Button::new(format!("workbench-export-json-{}-{}", key.0.0, key.1))
                .with_size(Size::Small)
                .compact()
                .icon(GIconName::File)
                .label("Export JSON")
                .tooltip(format!("Export {rows} as JSON"))
                .on_click(move |_, _, cx| {
                    export_text(
                        serialize_query_result_as_json(export_json_result.as_ref()),
                        "query-results.json",
                        cx,
                    );
                }),
        )
        .child(
            Button::new(format!("workbench-copy-csv-{}-{}", key.0.0, key.1))
                .with_size(Size::Small)
                .compact()
                .icon(GIconName::Copy)
                .label("Copy CSV")
                .tooltip(format!("Copy {rows} as CSV"))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        serialize_query_result_as_csv(copy_csv_result.as_ref()),
                    ));
                }),
        )
        .child(
            Button::new(format!("workbench-export-csv-{}-{}", key.0.0, key.1))
                .with_size(Size::Small)
                .compact()
                .icon(GIconName::File)
                .label("Export CSV")
                .tooltip(format!("Export {rows} as CSV"))
                .on_click(move |_, _, cx| {
                    export_text(
                        serialize_query_result_as_csv(export_csv_result.as_ref()),
                        "query-results.csv",
                        cx,
                    );
                }),
        )
}

/// How many past statements `history` keeps, per `(connection, database)`.
const MAX_HISTORY_ENTRIES: usize = 50;

/// One `(connection, database)`'s live workbench: its editor, completion
/// catalog, and last run's outcome. Created lazily the first time the
/// workbench is opened for that key (see `DatabasePanel::open_workbench`);
/// `history` is seeded from `DatabasePanel::workbench_history` at that point.
pub(crate) struct WorkbenchState {
    editor: Entity<EditorState>,
    catalog: Catalog,
    /// Moves the caret to a snippet's marker after it is inserted.
    _rewind_subscription: Subscription,
    /// Runs the query on Ctrl+Enter (Cmd+Enter on macOS) and saves the
    /// editor's text as it changes.
    _editor_subscription: Subscription,
    running: bool,
    /// SQL that writes to a production connection, waiting for a yes.
    pending_write: Option<String>,
    /// Stops the running query; `None` when the driver cannot.
    cancel: Option<CancellationToken>,
    result: Option<Result<Rc<QueryResult>, String>>,
    /// One outcome per statement of the last run; `result` is the one at
    /// `shown`.
    outcomes: Vec<Result<Rc<QueryResult>, String>>,
    shown: usize,
    /// Kept across runs; it is handed each new result.
    grid: Entity<TableState<ResultGrid>>,
    history: Vec<String>,
}

/// The schema object a workbench tree row belongs to, decoded from its
/// `TreeItem` id the same way `DatabasePanel::selected_schema_item` decodes
/// selection — a `view::`-prefixed id is a view, otherwise a table (a
/// column/index child's id still resolves to its owning table/view, since
/// the context menu offers table-level actions regardless of which row
/// under it was right-clicked).
fn tree_row_object_name(id: &str) -> Option<&str> {
    if let Some(rest) = id.strip_prefix("view::") {
        return rest.split_once("::").map(|(view, _)| view).or(Some(rest));
    }
    if let Some((table, _)) = id.split_once("::idx::") {
        return Some(table);
    }
    if let Some((table, _)) = id.split_once("::") {
        return Some(table);
    }
    Some(id)
}

/// A query this slow is listed under the bell when it ends.
const LONG_QUERY: std::time::Duration = std::time::Duration::from_secs(10);

impl DatabasePanel {
    /// Ensures a `WorkbenchState` exists for `key`, creating one (seeded from
    /// any persisted history) if this is the first time it's been opened
    /// this session. Called from `workbench::open` before the workspace tab
    /// is created/activated, so the tab always has state to render.
    pub(crate) fn ensure_workbench(
        &mut self,
        key: &SchemaKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workbench_tree_states.contains_key(key) {
            if let Some(SchemaState::Loaded { tables, views }) = self.schemas.get(key) {
                let items = crate::schema_tree_items(tables, views, "");
                let tree_state = cx.new(|cx| TreeState::new(cx).items(items));
                self.workbench_tree_states.insert(key.clone(), tree_state);
            }
        }
        if self.workbenches.contains_key(key) {
            return;
        }
        let catalog: Catalog = Rc::new(RefCell::new(self.completion_catalog(key)));
        let dialect = self.sql_dialect(key.0);
        let rewind = Rc::new(SnippetRewind::default());
        let provider = Rc::new(SqlCompletionProvider {
            catalog: catalog.clone(),
            rewind: rewind.clone(),
            dialect,
        });
        let draft = self.workbench_drafts.get(key).cloned().unwrap_or_default();
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .default_value(draft)
                .language("sql")
                .line_number(true)
                .soft_wrap(false)
                .placeholder("Write SQL...");
            editor.set_highlighter_factory(
                Rc::new(|_: &str| Some(Box::new(SqlHighlighter::new()) as _)),
                cx,
            );
            let lsp = editor.lsp_mut();
            lsp.completion_provider = Some(provider);
            lsp.completion_menu.max_width = px(440.);
            lsp.set_completion_highlighter(Rc::new(sql_completion::highlight_prefix));
            editor
        });
        let rewind_subscription =
            cx.subscribe(&editor, move |_, editor, event: &InputEditsEvent, cx| {
                let Some((edit, text)) = event.edits().last() else {
                    return;
                };
                if edit.start_byte > edit.new_end_byte || edit.new_end_byte > text.len() {
                    return;
                }
                let inserted = text.slice(edit.start_byte..edit.new_end_byte).to_string();
                let Some(caret) = rewind.caret_for(&inserted) else {
                    return;
                };
                let target = edit.start_byte + caret;
                cx.defer(move |cx| {
                    editor.update(cx, |editor, cx| {
                        editor.set_selections(vec![(target..target, false)], cx);
                    });
                });
            });
        let editor_key = key.clone();
        let editor_subscription = cx.subscribe(
            &editor,
            move |this, editor, event: &InputEvent, cx| match event {
                InputEvent::PressEnter {
                    secondary: true,
                    shift,
                } => {
                    if *shift {
                        this.run_statement_at_cursor(editor_key.clone(), cx);
                    } else {
                        this.run_workbench_query(editor_key.clone(), cx);
                    }
                }
                InputEvent::Change => {
                    let text = editor.read(cx).value().to_string();
                    this.set_workbench_draft(editor_key.clone(), text, cx);
                }
                _ => {}
            },
        );
        let grid = cx.new(|cx| TableState::new(ResultGrid::default(), window, cx));
        let history = self.workbench_history.get(key).cloned().unwrap_or_default();
        self.workbenches.insert(
            key.clone(),
            WorkbenchState {
                editor,
                catalog,
                _rewind_subscription: rewind_subscription,
                _editor_subscription: editor_subscription,
                running: false,
                pending_write: None,
                cancel: None,
                result: None,
                outcomes: Vec::new(),
                shown: 0,
                grid,
                history,
            },
        );
        cx.notify();
    }

    /// The workbench tab's display title for `id`'s `database` — shared
    /// between `open_workbench_tab` (a live, already-connected click) and
    /// `WorkbenchTab::deserialize` (a tab restored from a previous session,
    /// where the connection is re-established as part of the same call).
    fn workbench_tab_title(&self, id: ConnectionId, database: &str) -> SharedString {
        self.connections
            .iter()
            .find(|connection| connection.id == id)
            .map(|connection| {
                if database.is_empty() {
                    format!("SQL: {}", connection.title)
                } else {
                    format!("SQL: {} / {database}", connection.title)
                }
            })
            .unwrap_or_else(|| "SQL Workbench".to_string())
            .into()
    }

    /// The "Workbench" button's entry point: ensures `id`'s active database
    /// has a `WorkbenchState`, then opens (or activates, if already open) its
    /// real workspace tab.
    pub(crate) fn open_workbench_tab(
        &mut self,
        id: ConnectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let database = self.registry.active_database(id).unwrap_or_default();
        let key: SchemaKey = (id, database.clone());
        self.ensure_workbench(&key, window, cx);

        let title = self.workbench_tab_title(id, &database);

        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let Some(editor) = self
            .workbenches
            .get(&key)
            .map(|workbench| workbench.editor.clone())
        else {
            return;
        };
        let panel = cx.entity();
        workspace.update(cx, |workspace, cx| {
            open(panel, editor, key, title, workspace, window, cx);
        });
    }

    /// The tables and views of `key`'s currently loaded schema, with their
    /// columns. Empty when the schema hasn't loaded (or failed), which leaves
    /// only keywords, functions and snippets to suggest.
    fn completion_catalog(&self, key: &SchemaKey) -> Vec<(TableRef, Vec<ColumnMeta>)> {
        let Some(SchemaState::Loaded { tables, views }) = self.schemas.get(key) else {
            return Vec::new();
        };
        // PostgreSQL and SQL Server name tables outside their default schema as
        // `schema.name`.
        let qualified = matches!(
            self.sql_dialect(key.0),
            SqlDialect::Postgres | SqlDialect::TSql
        );
        let entry = |name: &str, kind: &str, columns: &[database_backend::ColumnInfo]| {
            let (schema, name) = match name.split_once('.').filter(|_| qualified) {
                Some((schema, name)) => (Some(schema.to_string()), name),
                None => (None, name),
            };
            let table = TableRef {
                schema,
                name: name.to_string(),
                kind: kind.to_string(),
                row_estimate: None,
            };
            let columns = columns
                .iter()
                .map(|column| ColumnMeta {
                    name: column.name.clone(),
                    type_name: Some(column.type_name.clone()),
                    nullable: Some(column.nullable),
                })
                .collect();
            (table, columns)
        };
        tables
            .iter()
            .map(|table| entry(&table.name, "table", &table.columns))
            .chain(
                views
                    .iter()
                    .map(|view| entry(&view.name, "view", &view.columns)),
            )
            .collect()
    }

    /// Replaces `key`'s completion catalog after a schema (re)fetch, so
    /// completion never keeps serving names from a previous schema.
    pub(crate) fn refresh_workbench_candidates(&mut self, key: &SchemaKey) {
        let catalog = self.completion_catalog(key);
        if let Some(workbench) = self.workbenches.get(key) {
            *workbench.catalog.borrow_mut() = catalog;
        }
    }

    /// Replaces the workbench editor's content with `sql` — what the schema
    /// tree's context-menu actions do instead of running immediately.
    fn insert_workbench_sql(
        &mut self,
        key: &SchemaKey,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(workbench) = self.workbenches.get(key) {
            workbench.editor.update(cx, |editor, cx| {
                editor.set_value(sql.clone(), window, cx);
            });
            // `set_value` reports no change, so the draft is saved here.
            self.set_workbench_draft(key.clone(), sql, cx);
        }
    }

    /// Drops `sql` into `id`'s workbench and runs it immediately, opening
    /// (or focusing) the workbench tab so the result is visible right away —
    /// the schema graph's node context menu's entry point (unlike the schema
    /// tree's equivalent menu, which only inserts and lets the user hit Run).
    /// `open_workbench_tab` ensures the `WorkbenchState` exists before the
    /// other two calls rely on it.
    pub(crate) fn run_canned_query(
        &mut self,
        id: ConnectionId,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_workbench_tab(id, window, cx);
        let database = self.registry.active_database(id).unwrap_or_default();
        let key: SchemaKey = (id, database);
        self.insert_workbench_sql(&key, sql, window, cx);
        self.run_workbench_query(key, cx);
    }

    /// Runs the workbench editor's current SQL against `key`'s own database,
    /// whichever database the connection has active: a tab belongs to one
    /// database, and with several open a run must not land on another. Does
    /// nothing unless that database is connected. Mirrors `fetch_schema`'s
    /// `mem::take`/`registry_busy` dance (see its doc comment) — the query is
    /// `&self`, but the task must still own the registry to stay `'static`.
    fn run_workbench_query(&mut self, key: SchemaKey, cx: &mut Context<Self>) {
        let Some(workbench) = self.workbenches.get(&key) else {
            return;
        };
        let editor = workbench.editor.read(cx);
        let sql = sql_to_run(&editor.selected_value(), &editor.value());
        self.run_workbench_sql(key, sql, cx);
    }

    /// Runs only the statement the cursor is in.
    fn run_statement_at_cursor(&mut self, key: SchemaKey, cx: &mut Context<Self>) {
        let Some(workbench) = self.workbenches.get(&key) else {
            return;
        };
        let dialect = self.sql_dialect(key.0);
        let editor = workbench.editor.read(cx);
        let text = editor.value();
        let Some(sql) = statement_at(&text, editor.cursor(), dialect).map(str::to_string) else {
            return;
        };
        self.run_workbench_sql(key, sql, cx);
    }

    pub(crate) fn db_type(&self, id: ConnectionId) -> DbType {
        self.connections
            .iter()
            .find(|connection| connection.id == id)
            .map_or(DbType::Postgres, |connection| connection.db_type)
    }

    fn sql_dialect(&self, id: ConnectionId) -> SqlDialect {
        self.connections
            .iter()
            .find(|connection| connection.id == id)
            .map(|connection| SqlDialect::from_db_type(connection.db_type))
            .unwrap_or_default()
    }

    /// Lays out the selected SQL, or the whole editor, as one undo step.
    fn format_workbench_sql(
        &mut self,
        key: &SchemaKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workbench) = self.workbenches.get(key) else {
            return;
        };
        let text = workbench.editor.update(cx, |editor, cx| {
            let selected = editor.selected_value();
            let formatted = if selected.trim().is_empty() {
                let formatted = format_sql(&editor.value())?;
                let all = 0..editor.value().len();
                editor.set_selections(vec![(all, false)], cx);
                formatted
            } else {
                format_sql(&selected)?
            };
            editor.replace(formatted, window, cx);
            Some(editor.value().to_string())
        });
        if let Some(text) = text {
            self.set_workbench_draft(key.clone(), text, cx);
        }
    }

    /// Picks a `.sql` file and puts it in the editor, as pasting it would.
    /// Nothing runs until Run is pressed.
    fn open_sql_file(&mut self, key: SchemaKey, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open SQL file".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = prompt
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .and_then(|mut paths| paths.pop())
            else {
                return;
            };
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let read = cx
                .background_spawn(async move { read_sql_file(&path) })
                .await;
            let text = match read {
                Ok(text) => text,
                Err(error) => {
                    let Ok(answer) = cx.update(|window, cx| {
                        window.prompt(
                            PromptLevel::Warning,
                            &format!("Could not open {name}"),
                            Some(&error),
                            &["OK"],
                            cx,
                        )
                    }) else {
                        return;
                    };
                    answer.await.ok();
                    return;
                }
            };

            let Ok(replaces) = this.read_with(cx, |this, cx| {
                this.workbenches.get(&key).is_some_and(|workbench| {
                    let current = workbench.editor.read(cx).value();
                    !current.trim().is_empty() && current.as_ref() != text
                })
            }) else {
                return;
            };
            if replaces {
                let Ok(answer) = cx.update(|window, cx| {
                    window.prompt(
                        PromptLevel::Info,
                        &format!("Replace the editor's SQL with {name}?"),
                        Some("Undo brings back what is there now."),
                        &["Replace", "Cancel"],
                        cx,
                    )
                }) else {
                    return;
                };
                if answer.await.ok() != Some(0) {
                    return;
                }
            }
            this.update_in(cx, |this, window, cx| {
                this.load_workbench_sql(&key, text, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Replaces the whole editor with `sql` as one undo step.
    fn load_workbench_sql(
        &mut self,
        key: &SchemaKey,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workbench) = self.workbenches.get_mut(key) else {
            return;
        };
        // A write still waiting for a yes is for the SQL being replaced.
        workbench.pending_write = None;
        let text = workbench.editor.update(cx, |editor, cx| {
            let all = 0..editor.value().len();
            editor.set_selections(vec![(all, false)], cx);
            editor.replace(sql, window, cx);
            editor.value().to_string()
        });
        self.set_workbench_draft(key.clone(), text, cx);
        cx.notify();
    }

    /// Whether `sql` only reads, by the rules of `id`'s database.
    fn only_reads(&self, id: ConnectionId, sql: &str) -> bool {
        let db_type = self
            .connections
            .iter()
            .find(|connection| connection.id == id)
            .map(|connection| connection.db_type);
        let dialect = match db_type {
            Some(DbType::MsSql) => Dialect::TSql,
            Some(DbType::MySql) => Dialect::MySql,
            Some(DbType::Oracle) => Dialect::Oracle,
            _ => Dialect::Postgres,
        };
        sql_guard::is_read_only(sql, dialect)
    }

    /// Runs `sql` unless the connection is read-only and it may write; on a
    /// production connection a write waits for a confirmation.
    fn run_workbench_sql(&mut self, key: SchemaKey, sql: String, cx: &mut Context<Self>) {
        let writes = !self.only_reads(key.0, &sql);
        let db_type = self.db_type(key.0);
        let (read_only, production) = self
            .connections
            .iter()
            .find(|connection| connection.id == key.0)
            .map(|connection| (connection.read_only, connection.production))
            .unwrap_or_default();
        let Some(workbench) = self.workbenches.get_mut(&key) else {
            return;
        };
        if workbench.running {
            return;
        }
        workbench.pending_write = None;
        let undo = (db_type == DbType::Oracle)
            .then(|| oracle::undo_statement(&sql))
            .flatten();
        if let Some(keyword) = undo {
            workbench.outcomes.clear();
            workbench.result = Some(Err(format!(
                "Nothing was run. Oracle statements are committed one by one as they run here, \
                 so {keyword} cannot undo anything. Remove it to run the rest."
            )));
            cx.notify();
            return;
        }
        if writes && read_only {
            workbench.outcomes.clear();
            workbench.result = Some(Err(
                "This connection is read-only, and this may change data. Nothing was run.".into(),
            ));
            cx.notify();
            return;
        }
        if writes && production {
            // An earlier result under the question would look like this ran.
            workbench.outcomes.clear();
            workbench.result = None;
            workbench.pending_write = Some(sql);
            cx.notify();
            return;
        }
        self.execute_workbench_sql(key, sql, cx);
    }

    /// Answers the production confirmation.
    fn confirm_write(&mut self, key: SchemaKey, run: bool, cx: &mut Context<Self>) {
        let pending = self
            .workbenches
            .get_mut(&key)
            .and_then(|workbench| workbench.pending_write.take());
        match pending {
            Some(sql) if run => self.execute_workbench_sql(key, sql, cx),
            _ => cx.notify(),
        }
    }

    /// The yes-or-no bar for a write on a production connection.
    fn render_write_confirmation(
        &self,
        key: &SchemaKey,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let sql = self.workbenches.get(key)?.pending_write.as_ref()?;
        let (run_key, stop_key) = (key.clone(), key.clone());
        Some(
            h_flex()
                .w_full()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().danger)
                .child(
                    v_flex()
                        .min_w_0()
                        .child(
                            Label::new("This may change data on a production connection.")
                                .text_sm()
                                .font_weight(FontWeight::BOLD),
                        )
                        .child(
                            Label::new(one_line_preview(sql))
                                .text_xs()
                                .text_color(cx.theme().muted_foreground),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("confirm-write-cancel")
                                .ghost()
                                .label("Don't run")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.confirm_write(stop_key.clone(), false, cx);
                                })),
                        )
                        .child(
                            Button::new("confirm-write-run")
                                .danger()
                                .label("Run it")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.confirm_write(run_key.clone(), true, cx);
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    fn execute_workbench_sql(&mut self, key: SchemaKey, sql: String, cx: &mut Context<Self>) {
        if self.registry_busy || !self.live_keys.contains(&key) {
            return;
        }
        let id = key.0;
        let database = key.1.clone();
        let Some(workbench) = self.workbenches.get(&key) else {
            return;
        };
        if workbench.running {
            return;
        }
        if sql.trim().is_empty() {
            return;
        }
        // A handle of its own: the registry stays free while this runs.
        let Some(session) = self.registry.session(id, &database) else {
            return;
        };
        let cancel = CancellationToken::new();

        if let Some(workbench) = self.workbenches.get_mut(&key) {
            workbench.running = true;
            workbench.cancel = session.can_cancel().then(|| cancel.clone());
            workbench.result = None;
            workbench.outcomes.clear();
            if !contains_password(&sql) {
                workbench.history.retain(|entry| entry != &sql);
                workbench.history.insert(0, sql.clone());
                workbench.history.truncate(MAX_HISTORY_ENTRIES);
            }
        }
        self.workbench_history.insert(
            key.clone(),
            self.workbenches
                .get(&key)
                .map(|workbench| workbench.history.clone())
                .unwrap_or_default(),
        );
        self.persist_workbench_history(cx);

        cx.notify();

        let refresh_schema = may_change_schema(&sql);
        let statements = script_statements(&sql, self.sql_dialect(id));

        let started = std::time::Instant::now();
        let cancelled = cancel.clone();

        cx.spawn(async move |this, cx| {
            let result = gpui_tokio::Tokio::spawn_result(cx, async move {
                let total = statements.len();
                let mut outcomes = Vec::with_capacity(total);
                let mut lost = false;
                for (index, statement) in statements.iter().enumerate() {
                    let outcome = session.execute(statement, &cancel).await;
                    let failed = outcome.is_err();
                    if let Err(error) = &outcome {
                        lost = session.lost_connection(&error.to_string()).await;
                    }
                    outcomes.push(
                        outcome.map_err(|err| statement_error(err.to_string(), index, total)),
                    );
                    if failed {
                        break;
                    }
                }
                anyhow::Ok((outcomes, lost))
            })
            .await;

            this.update(cx, |this, cx| {
                let Some(workbench) = this.workbenches.get_mut(&key) else {
                    return;
                };
                workbench.running = false;
                workbench.cancel = None;
                match result {
                    Ok((outcomes, lost)) => {
                        let failed = outcomes.iter().any(|outcome| outcome.is_err());
                        workbench.outcomes = outcomes
                            .into_iter()
                            .map(|outcome| outcome.map(Rc::new))
                            .collect();
                        let shown = first_to_show(&workbench.outcomes);
                        this.show_outcome(&key, shown, cx);
                        this.report_query(
                            &key,
                            started.elapsed(),
                            failed,
                            lost,
                            cancelled.is_cancelled(),
                            cx,
                        );
                        // Even a failed script may have applied its earlier
                        // statements, so refresh regardless of the outcome.
                        if refresh_schema {
                            this.fetch_schema_for(key.clone(), cx);
                        }
                    }
                    Err(err) => workbench.result = Some(Err(err.to_string())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Tells the bell about a lost session, or a query that took long enough
    /// for the user to have looked elsewhere.
    fn report_query(
        &self,
        key: &SchemaKey,
        took: std::time::Duration,
        failed: bool,
        lost: bool,
        cancelled: bool,
        cx: &mut Context<Self>,
    ) {
        let (kind, detail) = if lost {
            (
                forge_notifications::Kind::Error,
                "The connection was lost".to_string(),
            )
        } else if cancelled || took < LONG_QUERY {
            return;
        } else if failed {
            (
                forge_notifications::Kind::Error,
                format!("Query failed after {}s", took.as_secs()),
            )
        } else {
            (
                forge_notifications::Kind::Success,
                format!("Query finished in {}s", took.as_secs()),
            )
        };
        self.record_notification(key.0, Some(&key.1), kind, detail, cx);
    }

    pub(crate) fn query_running(&self, key: &SchemaKey) -> bool {
        self.workbenches
            .get(key)
            .is_some_and(|workbench| workbench.running)
    }

    /// Asks the server to stop `key`'s running query.
    fn cancel_workbench_query(&self, key: &SchemaKey) {
        if let Some(cancel) = self
            .workbenches
            .get(key)
            .and_then(|workbench| workbench.cancel.as_ref())
        {
            cancel.cancel();
        }
    }

    /// Stops what is running on `id`, or on one of its databases, before the
    /// session is closed.
    pub(crate) fn cancel_queries(&self, id: ConnectionId, database: Option<&str>) {
        for ((connection, name), workbench) in &self.workbenches {
            if *connection == id
                && database.is_none_or(|database| database == name)
                && let Some(cancel) = &workbench.cancel
            {
                cancel.cancel();
            }
        }
    }

    /// Puts the outcome of one statement of the last run on screen.
    fn show_outcome(&mut self, key: &SchemaKey, index: usize, cx: &mut Context<Self>) {
        let Some(workbench) = self.workbenches.get_mut(key) else {
            return;
        };
        let Some(outcome) = workbench.outcomes.get(index).cloned() else {
            return;
        };
        if let Ok(result) = &outcome {
            let result = result.clone();
            workbench.grid.update(cx, |grid, cx| {
                grid.delegate_mut().set_result(result);
                grid.clear_selection(cx);
                grid.refresh(cx);
                grid.scroll_to_row(0, cx);
                grid.scroll_to_col(0, cx);
            });
        }
        workbench.shown = index;
        workbench.result = Some(outcome);
        cx.notify();
    }

    /// A tab per statement, when the last run had more than one.
    fn render_result_tabs(
        &self,
        key: &SchemaKey,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let workbench = self.workbenches.get(key)?;
        if workbench.outcomes.len() < 2 {
            return None;
        }
        let key = key.clone();
        let tabs = workbench
            .outcomes
            .iter()
            .enumerate()
            .map(|(index, outcome)| Tab::new().label(outcome_label(index, outcome)));
        Some(
            div()
                .w_full()
                .flex_shrink_0()
                .child(
                    TabBar::new(SharedString::from(format!(
                        "workbench-result-tabs-{}-{}",
                        key.0.0, key.1
                    )))
                    .underline()
                    .selected_index(workbench.shown)
                    .children(tabs)
                    .on_click(cx.listener(
                        move |this, index: &usize, _, cx| {
                            this.show_outcome(&key, *index, cx);
                        },
                    )),
                )
                .into_any_element(),
        )
    }

    /// The workbench body: schema tree (left, with a context menu) and
    /// editor + Run + results (right) — `WorkbenchTab::render`'s content,
    /// via `WorkbenchTab::database_panel.update(cx, ...)`.
    pub(crate) fn render_workbench_body(
        &self,
        key: &SchemaKey,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = key.0;

        let Some(workbench) = self.workbenches.get(key) else {
            // Shouldn't normally happen — `workbench::open` calls
            // `ensure_workbench` before the tab is ever created — but a
            // fallback beats a blank tab if state was somehow lost (e.g. a
            // deserialized tab from a previous session, before its
            // `WorkbenchState` exists again this run).
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    Icon::new(GIconName::SquareTerminal)
                        .with_size(Size::Large)
                        .text_color(cx.theme().muted_foreground),
                )
                .child(Label::new("Workbench state unavailable.").text_sm())
                .into_any_element();
        };

        let tree_state = self.workbench_tree_states.get(key).cloned();
        let running = workbench.running;
        let result = workbench.result.clone();
        let history = workbench.history.clone();

        h_resizable(("workbench-body", id.0))
            .child(
                resizable_panel()
                    .size(gpui::px(260.))
                    .size_range(gpui::px(200.)..gpui::px(420.))
                    .flex_none()
                    .child(self.render_workbench_sidebar(id, key, tree_state, &history, cx)),
            )
            .child(
                resizable_panel()
                    .child(self.render_workbench_editor_and_results(id, key, running, result, cx)),
            )
            .into_any_element()
    }

    /// Left pane: the same schema tree the explorer uses (so it stays in
    /// sync automatically — same `tree_state`), with a right-click menu that
    /// inserts a ready-made statement into the editor, plus a compact
    /// history list underneath.
    fn render_workbench_sidebar(
        &self,
        id: ConnectionId,
        key: &SchemaKey,
        tree_state: Option<gpui::Entity<gpui_component::tree::TreeState>>,
        history: &[String],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let key = key.clone();
        let panel = cx.entity();
        let (tables, views) = match self.schemas.get(&key) {
            Some(SchemaState::Loaded { tables, views }) => (tables.clone(), views.clone()),
            _ => Default::default(),
        };

        let db_type = self.db_type(id);
        let tree_element: gpui::AnyElement = match tree_state {
            Some(tree_state) => tree(&tree_state, move |ix, entry, is_selected, _window, cx| {
                schema_tree_row(ix, entry, is_selected, &tables, &views, cx)
            })
            .context_menu({
                let panel = panel.clone();
                let key = key.clone();
                move |_ix, entry, menu, _window, _cx| {
                    let Some(name) = tree_row_object_name(entry.item().id.as_str()) else {
                        return menu;
                    };
                    let name = sql_table_name(db_type, name);
                    let panel_select = panel.clone();
                    let panel_where = panel.clone();
                    let name_select = name.clone();
                    let name_where = name.clone();
                    let key_select = key.clone();
                    let key_where = key.clone();
                    menu.item(
                        PopupMenuItem::new(format!("SELECT * FROM {name}")).on_click(
                            move |_, window, cx| {
                                let sql = preview_sql(db_type, &name_select);
                                panel_select.update(cx, |this, cx| {
                                    this.insert_workbench_sql(&key_select, sql, window, cx);
                                });
                            },
                        ),
                    )
                    .item(
                        PopupMenuItem::new(format!("SELECT * FROM {name} WHERE …")).on_click(
                            move |_, window, cx| {
                                let sql = format!("SELECT * FROM {name_where} WHERE ;");
                                panel_where.update(cx, |this, cx| {
                                    this.insert_workbench_sql(&key_where, sql, window, cx);
                                });
                            },
                        ),
                    )
                }
            })
            .into_any_element(),
            None => v_flex()
                .w_full()
                .items_center()
                .py_6()
                .child(
                    Label::new("No schema loaded")
                        .text_sm()
                        .text_color(cx.theme().muted_foreground),
                )
                .into_any_element(),
        };

        v_flex()
            .id(("workbench-sidebar", id.0))
            .size_full()
            .min_w_0()
            .child(
                div()
                    .id(("workbench-tree-scroll", id.0))
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .child(tree_element),
            )
            .when(!history.is_empty(), |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .gap_1()
                        .px_2()
                        .py_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            Label::new("History")
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            div()
                                .id(("workbench-history-scroll", id.0))
                                .w_full()
                                .max_h(gpui::px(160.))
                                .overflow_y_scroll()
                                .child(v_flex().gap_1().children(history.iter().enumerate().map(
                                    |(ix, entry)| {
                                        let sql = entry.clone();
                                        let key = key.clone();
                                        let preview = one_line_preview(entry);
                                        // A button centres its label, so the text is a
                                        // full-width child instead.
                                        Button::new(("workbench-history-entry", ix))
                                            .ghost()
                                            .w_full()
                                            .accessibility_label(preview.clone())
                                            .child(
                                                div()
                                                    .w_full()
                                                    .text_left()
                                                    .truncate()
                                                    .child(preview),
                                            )
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, window, cx| {
                                                    this.insert_workbench_sql(
                                                        &key,
                                                        sql.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ))
                                    },
                                ))),
                        ),
                )
            })
    }

    /// Right pane: the Run toolbar, then the editor over the results with a
    /// draggable splitter between them.
    fn render_workbench_editor_and_results(
        &self,
        id: ConnectionId,
        key: &SchemaKey,
        running: bool,
        result: Option<Result<Rc<QueryResult>, String>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(workbench) = self.workbenches.get(key) else {
            return div().into_any_element();
        };
        let busy = self.registry_busy;
        let run_key = key.clone();
        let cancel_key = key.clone();
        let cancellable = workbench.cancel.is_some();
        // The grid scrolls itself; the messages shown in its place do not.
        let shows_grid = !running
            && matches!(&result, Some(Ok(result))
                if result.rows_affected.is_none() && !result.columns.is_empty());

        let format_key = key.clone();
        let format_button_key = key.clone();
        let open_key = key.clone();
        v_flex()
            .id(("workbench-editor", id.0))
            .size_full()
            .min_w_0()
            .on_action(cx.listener(move |this, _: &FormatSql, window, cx| {
                this.format_workbench_sql(&format_key, window, cx);
            }))
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Label::new("SQL Workbench")
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD),
                            )
                            .children(
                                self.connections
                                    .iter()
                                    .find(|connection| connection.id == id)
                                    .into_iter()
                                    .flat_map(|connection| {
                                        [
                                            connection.production.then_some("PRODUCTION"),
                                            connection.read_only.then_some("READ-ONLY"),
                                        ]
                                    })
                                    .flatten()
                                    .map(|label| {
                                        Label::new(label)
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(cx.theme().danger)
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new(("open-sql-file", id.0))
                                    .ghost()
                                    .label("Open SQL file")
                                    .tooltip("Put a .sql file in the editor, ready to run")
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.open_sql_file(open_key.clone(), window, cx);
                                        },
                                    )),
                            )
                            .child(
                                Button::new(("format-query", id.0))
                                    .ghost()
                                    .label("Format")
                                    .tooltip("Lay out the SQL (Shift+Alt+F)")
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.format_workbench_sql(
                                                &format_button_key,
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                            )
                            .child(if cancellable {
                                Button::new(("cancel-query", id.0))
                                    .danger()
                                    .label("Cancel")
                                    .tooltip("Stop the running query")
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                        this.cancel_workbench_query(&cancel_key);
                                    }))
                            } else {
                                Button::new(("run-query", id.0))
                                    .primary()
                                    .disabled(running || busy)
                                    .label(if running { "Running…" } else { "Run" })
                                    .icon(GIconName::Play)
                                    .tooltip(if cfg!(target_os = "macos") {
                                        "Run the selection, or everything (Cmd+Enter)"
                                    } else {
                                        "Run the selection, or everything (Ctrl+Enter)"
                                    })
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.run_workbench_query(run_key.clone(), cx);
                                    }))
                            }),
                    ),
            )
            .when(
                self.workbench_drafts
                    .get(key)
                    .is_some_and(|text| contains_password(text)),
                |this| {
                    this.child(
                        div().w_full().flex_shrink_0().px_3().py_1().child(
                            Label::new(
                                "Contains a password: not saved to history, and this \
                                 editor's text is not kept after a restart.",
                            )
                            .text_xs()
                            .text_color(cx.theme().warning),
                        ),
                    )
                },
            )
            .children(self.render_write_confirmation(key, cx))
            .child(
                div().w_full().flex_1().min_h_0().child(
                    v_resizable(SharedString::from(format!(
                        "workbench-split-{}-{}",
                        key.0.0, key.1
                    )))
                    .child(
                        resizable_panel()
                            .size(gpui::px(220.))
                            .size_range(gpui::px(80.)..gpui::px(900.))
                            .flex_none()
                            .child(
                                div().size_full().child(
                                    Editor::new(&workbench.editor)
                                        .bordered(false)
                                        .h(relative(1.)),
                                ),
                            ),
                    )
                    .child(
                        resizable_panel().child(
                            div()
                                .id(("workbench-results", id.0))
                                .size_full()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .p_3()
                                .when(!shows_grid, |this| this.overflow_scroll())
                                .children(self.render_result_tabs(key, cx))
                                .child(self.render_workbench_results(key, running, result, cx)),
                        ),
                    ),
                ),
            )
            .into_any_element()
    }

    /// The results area: a spinner while running, the error banner, the
    /// affected-row message, or the results grid — whichever `result`
    /// (or `running`) says applies.
    fn render_workbench_results(
        &self,
        key: &SchemaKey,
        running: bool,
        result: Option<Result<Rc<QueryResult>, String>>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if running {
            return h_flex()
                .items_center()
                .gap_2()
                .child(Spinner::new().with_size(Size::Medium))
                .child(
                    Label::new("Running…")
                        .text_sm()
                        .text_color(cx.theme().muted_foreground),
                )
                .into_any_element();
        }

        match result {
            None => v_flex()
                .w_full()
                .items_center()
                .py_10()
                .gap_2()
                .child(
                    Label::new("No query run yet")
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(
                    Label::new(
                        "Write SQL above and click Run, or right-click a table on the left.",
                    )
                    .text_sm()
                    .text_color(cx.theme().muted_foreground),
                )
                .into_any_element(),
            Some(Err(message)) => v_flex()
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(GIconName::TriangleAlert)
                                .with_size(Size::Small)
                                .text_color(cx.theme().danger_foreground),
                        )
                        .child(
                            Label::new("Query failed")
                                .text_sm()
                                .font_weight(FontWeight::BOLD),
                        ),
                )
                .child(Label::new(message).text_sm().text_color(cx.theme().danger))
                .into_any_element(),
            Some(Ok(result)) => self
                .render_query_result_table(key, &result, cx)
                .into_any_element(),
        }
    }

    fn render_query_result_table(
        &self,
        key: &SchemaKey,
        result: &QueryResult,
        cx: &App,
    ) -> impl IntoElement {
        if let Some(rows_affected) = result.rows_affected {
            return v_flex()
                .gap_1()
                .child(
                    Label::new(format!("{rows_affected} row(s) affected"))
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(
                    Label::new(format!("{} ms", result.exec_ms))
                        .text_xs()
                        .text_color(cx.theme().muted_foreground),
                )
                .into_any_element();
        }

        if result.columns.is_empty() {
            return v_flex()
                .w_full()
                .items_center()
                .py_10()
                .child(
                    Label::new("Query returned no columns")
                        .text_sm()
                        .text_color(cx.theme().muted_foreground),
                )
                .into_any_element();
        }

        let Some(grid) = self
            .workbenches
            .get(key)
            .map(|workbench| workbench.grid.clone())
        else {
            return div().into_any_element();
        };

        v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .gap_2()
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .items_center()
                    .child(
                        Label::new(if result.truncated {
                            format!("first {} rows, limit reached", result.rows.len())
                        } else {
                            format!("{} row(s)", result.rows.len())
                        })
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM),
                    )
                    .child(
                        Label::new(format!("{} ms", result.exec_ms))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(render_query_result_actions(key, result)),
            )
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .on_action({
                        let grid = grid.clone();
                        move |_: &CopyResultRow, _, cx| {
                            let grid = grid.read(cx);
                            let text = grid
                                .selected_row()
                                .and_then(|row_ix| grid.delegate().row_copy(row_ix));
                            if let Some(text) = text {
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                            }
                        }
                    })
                    .child(DataTable::new(&grid).stripe(true).with_size(Size::Small)),
            )
            .into_any_element()
    }

    fn set_workbench_draft(&mut self, key: SchemaKey, text: String, cx: &mut Context<Self>) {
        if text.is_empty() {
            self.workbench_drafts.remove(&key);
        } else {
            self.workbench_drafts.insert(key, text);
        }
        self.persist_workbench_drafts(cx);
    }

    /// Writes every workbench's editor text after a short pause in typing.
    pub(crate) fn persist_workbench_drafts(&mut self, cx: &mut Context<Self>) {
        let kvp = db::kvp::KeyValueStore::global(cx);
        self._workbench_drafts_task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(workspace::SERIALIZATION_THROTTLE_TIME)
                .await;
            // Read after the pause, so typing does not copy the text each key.
            let Ok(json) = this.read_with(cx, |this, _| drafts_to_json(&this.workbench_drafts))
            else {
                return;
            };
            cx.background_spawn(async move {
                kvp.write_kvp(DATABASE_WORKBENCH_DRAFTS_KVP_KEY.to_string(), json?)
                    .await?;
                anyhow::Ok(())
            })
            .await
            .ok();
        });
    }

    pub(crate) fn load_persisted_workbench_drafts(
        cx: &App,
    ) -> std::collections::HashMap<SchemaKey, String> {
        let kvp = db::kvp::KeyValueStore::global(cx);
        let Some(json) = kvp
            .read_kvp(DATABASE_WORKBENCH_DRAFTS_KVP_KEY)
            .ok()
            .flatten()
        else {
            return Default::default();
        };
        let mut drafts = drafts_from_json(&json);
        let saved = drafts.len();
        drafts.retain(|_, text| !contains_password(text));
        if drafts.len() != saved {
            let json = drafts_to_json(&drafts);
            cx.background_spawn(async move {
                kvp.write_kvp(DATABASE_WORKBENCH_DRAFTS_KVP_KEY.to_string(), json?)
                    .await
            })
            .detach_and_log_err(cx);
        }
        drafts
    }

    /// Persists `self.workbench_history` — every `(connection, database)`'s
    /// past statements, not just currently-open workbenches' — after a
    /// short debounce, mirroring `persist_schema_cache`.
    fn persist_workbench_history(&mut self, cx: &mut Context<Self>) {
        let entries: Vec<SerializedWorkbenchHistoryEntry> = self
            .workbench_history
            .iter()
            .filter(|(_, history)| !history.is_empty())
            .map(
                |((connection_id, database), history)| SerializedWorkbenchHistoryEntry {
                    connection_id: *connection_id,
                    database: database.clone(),
                    history: history.clone(),
                },
            )
            .collect();
        let kvp = db::kvp::KeyValueStore::global(cx);

        self._workbench_persist_task = cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(workspace::SERIALIZATION_THROTTLE_TIME)
                .await;
            cx.background_spawn(async move {
                let json = serde_json::to_string(&SerializedWorkbenchHistory { entries })?;
                kvp.write_kvp(DATABASE_WORKBENCH_HISTORY_KVP_KEY.to_string(), json)
                    .await?;
                anyhow::Ok(())
            })
            .await
            .ok();
        });
    }

    pub(crate) fn load_persisted_workbench_history(
        cx: &App,
    ) -> std::collections::HashMap<SchemaKey, Vec<String>> {
        let kvp = db::kvp::KeyValueStore::global(cx);
        let Some(mut cache) = kvp
            .read_kvp(DATABASE_WORKBENCH_HISTORY_KVP_KEY)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str::<SerializedWorkbenchHistory>(&json).ok())
        else {
            return Default::default();
        };
        // Earlier builds kept statements with passwords: rewrite without them.
        if remove_passwords(&mut cache) {
            let json = serde_json::to_string(&cache);
            cx.background_spawn(async move {
                kvp.write_kvp(DATABASE_WORKBENCH_HISTORY_KVP_KEY.to_string(), json?)
                    .await
            })
            .detach_and_log_err(cx);
        }
        cache
            .entries
            .into_iter()
            .map(|entry| ((entry.connection_id, entry.database), entry.history))
            .collect()
    }
}

const DATABASE_WORKBENCH_HISTORY_KVP_KEY: &str = "database-panel-workbench-history";
const DATABASE_WORKBENCH_DRAFTS_KVP_KEY: &str = "database-panel-workbench-drafts";

#[derive(serde::Serialize, serde::Deserialize)]
struct SerializedWorkbenchDraft {
    connection_id: ConnectionId,
    database: String,
    text: String,
}

fn drafts_to_json(
    drafts: &std::collections::HashMap<SchemaKey, String>,
) -> serde_json::Result<String> {
    let entries = drafts
        .iter()
        .filter(|(_, text)| !contains_password(text))
        .map(
            |((connection_id, database), text)| SerializedWorkbenchDraft {
                connection_id: *connection_id,
                database: database.clone(),
                text: text.clone(),
            },
        )
        .collect::<Vec<_>>();
    serde_json::to_string(&entries)
}

fn drafts_from_json(json: &str) -> std::collections::HashMap<SchemaKey, String> {
    serde_json::from_str::<Vec<SerializedWorkbenchDraft>>(json)
        .unwrap_or_default()
        .into_iter()
        .map(|draft| ((draft.connection_id, draft.database), draft.text))
        .collect()
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SerializedWorkbenchHistoryEntry {
    connection_id: ConnectionId,
    database: String,
    history: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct SerializedWorkbenchHistory {
    entries: Vec<SerializedWorkbenchHistoryEntry>,
}

/// Takes statements with passwords out of saved history. Says whether any were.
fn remove_passwords(cache: &mut SerializedWorkbenchHistory) -> bool {
    let mut removed = false;
    for entry in &mut cache.entries {
        let before = entry.history.len();
        entry.history.retain(|sql| !contains_password(sql));
        removed |= entry.history.len() != before;
    }
    removed
}

/// What Run executes: the selected SQL, or the whole editor when nothing but
/// whitespace is selected.
fn sql_to_run(selected: &str, all: &str) -> String {
    if selected.trim().is_empty() {
        all.to_string()
    } else {
        selected.to_string()
    }
}

/// A single-line preview of a (possibly multi-line) history entry, for the
/// sidebar's compact history buttons.
fn one_line_preview(sql: &str) -> String {
    let flattened = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let preview = flattened.chars().take(60).collect::<String>();
    if flattened.chars().count() > 60 {
        format!("{preview}…")
    } else {
        preview
    }
}

/// Opens (or activates, if already open in the active pane) the workspace
/// tab for `key` — the same "find existing, else create" shape
/// `npm_manager_panel::open` uses. Not registered as a global action (no
/// keybinding/command-palette entry) since the only entry point is
/// `DatabasePanel::open_workbench_tab`'s button.
fn open(
    database_panel: Entity<DatabasePanel>,
    editor: Entity<EditorState>,
    key: SchemaKey,
    title: SharedString,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let existing = workspace
        .active_pane()
        .read(cx)
        .items()
        .find_map(|item| item.downcast::<WorkbenchTab>())
        .filter(|tab| tab.read(cx).key == key);

    if let Some(existing) = existing {
        workspace.activate_item(&existing, true, true, window, cx);
    } else {
        let tab = cx.new(|cx| WorkbenchTab::new(database_panel, key, title, editor, cx));
        workspace.add_item_to_active_pane(Box::new(tab), None, true, window, cx);
    }
}

/// A real workspace tab (an [`Item`]) hosting one `(connection, database)`'s
/// SQL workbench — see this module's doc comment for why it's a tab and not
/// a view inside `DatabasePanel`. A thin shell: all state and rendering
/// logic live on `DatabasePanel`, reached through `database_panel`.
pub struct WorkbenchTab {
    editor: Entity<EditorState>,
    database_panel: Entity<DatabasePanel>,
    key: SchemaKey,
    title: SharedString,
    /// Set once this tab has asked for its database to be connected, which it
    /// does the first time it shows: a tab restored from last session opens
    /// at once and connects here, not while the app starts.
    connect_requested: bool,
}

impl WorkbenchTab {
    fn new(
        database_panel: Entity<DatabasePanel>,
        key: SchemaKey,
        title: SharedString,
        editor: Entity<EditorState>,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            editor,
            database_panel,
            key,
            title,
            connect_requested: false,
        }
    }
}

impl EventEmitter<()> for WorkbenchTab {}

impl Focusable for WorkbenchTab {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.read(cx).focus_handle(cx)
    }
}

impl Render for WorkbenchTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key = self.key.clone();
        if !self.connect_requested {
            self.connect_requested = true;
            let panel = self.database_panel.clone();
            let key = key.clone();
            window.defer(cx, move |_, cx| {
                panel.update(cx, |panel, cx| panel.request_database(key, cx));
            });
        }
        self.database_panel.update(cx, |panel, cx| {
            if panel.database_unavailable(&key) {
                panel.render_database_placeholder(&key, cx)
            } else {
                panel.render_workbench_body(&key, cx).into_any_element()
            }
        })
    }
}

impl Item for WorkbenchTab {
    type Event = ();

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        self.title.clone()
    }

    fn tab_tooltip_text(&self, _cx: &App) -> Option<SharedString> {
        Some(self.title.clone())
    }
}

impl workspace::SerializableItem for WorkbenchTab {
    fn serialized_item_kind() -> &'static str {
        "database_workbench"
    }

    /// Persisting the tab just records `(connection, database)`; the actual
    /// SQL text/results/history live in `DatabasePanel::workbench_history`'s
    /// own JSON persistence (see `persist_workbench_history`), not here.
    fn cleanup(
        workspace_id: workspace::WorkspaceId,
        alive_items: Vec<workspace::ItemId>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>> {
        let db = crate::persistence::DatabasePanelTabsDb::global(cx);
        cx.background_spawn(async move { db.delete_unloaded(workspace_id, alive_items).await })
    }

    /// Recreates the tab at once, without waiting for its database: the tab
    /// connects it the first time it shows (see `connect_requested`), and
    /// until then says it is not connected. Waiting here made every restored
    /// tab queue behind the others' connections and time out. Only a
    /// connection that has since been deleted fails the restore, with a toast
    /// naming it.
    fn deserialize(
        _project: Entity<project::Project>,
        workspace: gpui::WeakEntity<Workspace>,
        workspace_id: workspace::WorkspaceId,
        item_id: workspace::ItemId,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Entity<Self>>> {
        let db = crate::persistence::DatabasePanelTabsDb::global(cx);
        window.spawn(cx, async move |cx| {
            let persisted = db
                .tab_for_item(item_id, workspace_id)?
                .filter(|tab| tab.kind == crate::persistence::TabKind::Workbench)
                .ok_or_else(|| anyhow::anyhow!("No workbench tab persisted for item"))?;
            let key: SchemaKey = (persisted.connection_id, persisted.database);

            let workspace_entity = workspace
                .upgrade()
                .ok_or_else(|| anyhow::anyhow!("Workspace released before workbench restore"))?;
            let panel = workspace_entity
                .read_with(cx, |workspace, cx| workspace.panel::<DatabasePanel>(cx))
                .ok_or_else(|| anyhow::anyhow!("Database panel not available"))?;

            let connection_exists = panel.read_with(cx, |panel, _| {
                panel
                    .connections
                    .iter()
                    .any(|connection| connection.id == key.0)
            });
            if !connection_exists {
                log::warn!("database_panel: workbench restore for {key:?} failed: connection no longer exists");
                let message = panel.read_with(cx, |panel, _| panel.reopen_failure_message(&key));
                workspace_entity.update(cx, |workspace, cx| {
                    workspace.show_toast(
                        workspace::Toast::new(
                            workspace::notifications::NotificationId::unique::<WorkbenchTab>(),
                            message,
                        ),
                        cx,
                    );
                });
                anyhow::bail!("database connection could not be reopened");
            }

            cx.update(|window, cx| {
                let (id, database) = key.clone();
                let (editor, title) = panel.update(cx, |panel, cx| {
                    panel.ensure_workbench(&key, window, cx);
                    let editor = panel
                        .workbenches
                        .get(&key)
                        .map(|workbench| workbench.editor.clone());
                    (editor, panel.workbench_tab_title(id, &database))
                });
                let editor = editor
                    .ok_or_else(|| anyhow::anyhow!("Workbench state missing after reconnect"))?;
                anyhow::Ok(cx.new(|cx| WorkbenchTab::new(panel.clone(), key, title, editor, cx)))
            })?
        })
    }

    fn serialize(
        &mut self,
        workspace: &mut Workspace,
        item_id: workspace::ItemId,
        _closing: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<()>>> {
        let workspace_id = workspace.database_id()?;
        let (connection_id, database) = self.key.clone();
        let db = crate::persistence::DatabasePanelTabsDb::global(cx);
        Some(cx.background_spawn(async move {
            db.save_tab(
                workspace_id,
                item_id,
                crate::persistence::TabKind::Workbench,
                connection_id,
                database,
            )
            .await
        }))
    }

    fn should_serialize(&self, _event: &Self::Event) -> bool {
        false
    }
}

/// True when running `sql` may have changed the database's structure, so the
/// cached schema (tree, explorer, graph) is out of date. Looks at the first
/// word of each `;`-separated statement, skipping leading comments — a
/// deliberately cheap test: a false positive only costs one extra schema
/// fetch, and a plain `SELECT`/`INSERT`/`UPDATE`/`DELETE` never triggers one.
fn may_change_schema(sql: &str) -> bool {
    sql.split(';').any(|statement| {
        let mut rest = statement.trim_start();
        loop {
            if let Some(after) = rest.strip_prefix("--") {
                rest = after
                    .split_once('\n')
                    .map_or("", |(_, tail)| tail)
                    .trim_start();
            } else if let Some(after) = rest.strip_prefix("/*") {
                rest = after
                    .split_once("*/")
                    .map_or("", |(_, tail)| tail)
                    .trim_start();
            } else {
                break;
            }
        }
        let word: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect::<String>()
            .to_ascii_lowercase();
        matches!(word.as_str(), "create" | "alter" | "drop" | "rename")
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn passwords_are_not_written_to_disk() {
        let key = (ConnectionId(1), "db".to_string());
        let secret = "CREATE USER app WITH PASSWORD 'secret'".to_string();
        let drafts = std::collections::HashMap::from([(key.clone(), secret.clone())]);
        assert!(!drafts_to_json(&drafts).unwrap().contains("secret"));

        let mut cache = SerializedWorkbenchHistory {
            entries: vec![SerializedWorkbenchHistoryEntry {
                connection_id: key.0,
                database: key.1,
                history: vec![secret, "SELECT 1".to_string()],
            }],
        };
        assert!(remove_passwords(&mut cache));
        assert_eq!(cache.entries[0].history, ["SELECT 1"]);
        assert!(!remove_passwords(&mut cache));
    }

    #[test]
    fn sql_files_are_read_as_utf8_or_utf16() {
        let expected = Ok("SELECT 'é';\nSELECT 2;".to_string());
        let text = "SELECT 'é';\r\nSELECT 2;";
        assert_eq!(super::decode_sql_file(text.as_bytes().to_vec()), expected);

        let mut with_mark = vec![0xEF, 0xBB, 0xBF];
        with_mark.extend_from_slice(text.as_bytes());
        assert_eq!(super::decode_sql_file(with_mark), expected);

        let mut little = vec![0xFF, 0xFE];
        little.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(super::decode_sql_file(little), expected);

        let mut big = vec![0xFE, 0xFF];
        big.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(super::decode_sql_file(big), expected);

        assert!(super::decode_sql_file(vec![0xFF, 0xFE, 0x41]).is_err());
        assert!(super::decode_sql_file(vec![0xC3, 0x28]).is_err());
        assert!(super::decode_sql_file(b"SQLite\0\x01".to_vec()).is_err());
    }

    #[test]
    fn ddl_statements_may_change_the_schema() {
        assert!(may_change_schema("CREATE TABLE t (id int)"));
        assert!(may_change_schema("  alter table t add x int;"));
        assert!(may_change_schema("drop view v"));
        assert!(may_change_schema("rename t to u"));
        assert!(may_change_schema("-- note\ncreate table t (id int)"));
        assert!(may_change_schema("/* hi */ DROP TABLE t"));
    }

    #[test]
    fn a_ddl_statement_later_in_a_script_counts() {
        assert!(may_change_schema(
            "insert into t values (1);\ncreate index i on t (id);"
        ));
        assert!(may_change_schema("select 1 from dual;; ; drop table t;"));
    }

    #[test]
    fn data_statements_do_not_change_the_schema() {
        assert!(!may_change_schema("SELECT * FROM t"));
        assert!(!may_change_schema("insert into t values (1)"));
        assert!(!may_change_schema("update t set x = 1; delete from t"));
        assert!(!may_change_schema("select 'create table' from dual"));
        assert!(!may_change_schema(""));
    }

    use super::*;

    #[test]
    fn drafts_survive_a_round_trip() {
        let drafts = std::collections::HashMap::from_iter([(
            (ConnectionId(3), "bookstore".to_string()),
            "SELECT *\nFROM sales;".to_string(),
        )]);
        let json = drafts_to_json(&drafts).unwrap();
        assert_eq!(drafts_from_json(&json), drafts);
        assert!(drafts_from_json("not json").is_empty());
    }

    #[test]
    fn a_selection_runs_instead_of_the_whole_editor() {
        let all = "select 1;\nselect 2;";
        assert_eq!(sql_to_run("select 2;", all), "select 2;");
        assert_eq!(sql_to_run("", all), all);
        assert_eq!(sql_to_run(" \n", all), all);
    }

    fn sample_result() -> QueryResult {
        QueryResult {
            columns: vec!["id".to_string(), "name".to_string()],
            rows: vec![
                vec![Some("1".to_string()), Some("O'Reilly".to_string())],
                vec![Some("2".to_string()), None],
            ],
            rows_affected: None,
            exec_ms: 0,
            truncated: false,
        }
    }

    #[test]
    fn serializes_query_result_as_sql() {
        assert_eq!(
            serialize_query_result_as_sql(&sample_result()),
            "SELECT '1' AS \"id\", 'O''Reilly' AS \"name\"\nUNION ALL\nSELECT '2', NULL;\n"
        );
    }

    #[test]
    fn serializes_empty_query_result_as_sql() {
        let result = QueryResult {
            columns: vec!["id".to_string()],
            ..QueryResult::default()
        };
        assert_eq!(
            serialize_query_result_as_sql(&result),
            "SELECT NULL AS \"id\" WHERE 1 = 0;\n"
        );
    }

    #[test]
    fn a_run_opens_on_the_failure_or_the_last_rows() {
        let rows: Result<Rc<QueryResult>, String> = Ok(Rc::new(QueryResult {
            columns: vec!["a".to_string()],
            ..QueryResult::default()
        }));
        let none: Result<Rc<QueryResult>, String> = Ok(Rc::new(QueryResult {
            rows_affected: Some(2),
            ..QueryResult::default()
        }));
        let failed: Result<Rc<QueryResult>, String> = Err("no".to_string());

        assert_eq!(first_to_show(&[rows.clone(), none.clone()]), 0);
        assert_eq!(first_to_show(&[none.clone(), none.clone()]), 1);
        assert_eq!(first_to_show(&[rows, failed.clone()]), 1);
        assert_eq!(outcome_label(1, &none), "2: 2 affected");
        assert_eq!(outcome_label(0, &failed), "1: error");
        assert_eq!(statement_error("no".into(), 0, 1), "no");
        assert!(statement_error("no".into(), 0, 3).contains("were not run"));
    }

    #[test]
    fn serializes_query_result_as_csv() {
        let result = QueryResult {
            columns: vec!["id".to_string(), "a,b".to_string()],
            rows: vec![
                vec![Some("1".to_string()), Some("say \"hi\",\nbye".to_string())],
                vec![Some("2".to_string()), None],
            ],
            ..QueryResult::default()
        };
        assert_eq!(
            serialize_query_result_as_csv(&result),
            "id,\"a,b\"\r\n1,\"say \"\"hi\"\",\nbye\"\r\n2,\r\n"
        );
    }

    #[test]
    fn serializes_query_result_as_json() {
        let json: serde_json::Value =
            serde_json::from_str(&serialize_query_result_as_json(&sample_result())).unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                { "id": "1", "name": "O'Reilly" },
                { "id": "2", "name": null }
            ])
        );
    }
}

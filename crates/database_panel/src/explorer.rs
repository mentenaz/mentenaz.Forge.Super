//! The schema explorer pane: a shared case-insensitive filter input plus a
//! `gpui_component` `tree()` built from `TreeState`'s native selection.
//! Tables and views are both top-level folder entries (id `table_name` /
//! `view::view_name`), each expanding to one leaf row per column (and, for a
//! table, per index too) — see `schema_tree_items` for how the item list
//! itself is built.

use database_backend::{ConnectionConfig, ConnectionId, TableInfo, ViewInfo};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};
use gpui_component::{
    Sizable as _, Size,
    badge::Badge,
    h_flex,
    input::Input,
    tree::{TreeState, tree},
    v_flex,
};
use ui::{Color, Label, LabelCommon as _, LabelSize};

use crate::tree_row::schema_tree_row;
use crate::{DatabasePanel, SchemaState};

impl DatabasePanel {
    /// The primary schema browser: filter + tree. One `tree_state` per
    /// `(connection, database)`, so expansion state and rows for one survive
    /// tab switches and re-renders without leaking into another database on
    /// the same connection.
    pub(crate) fn render_explorer_pane(
        &self,
        connection: &ConnectionConfig,
        tables: &[TableInfo],
        views: &[ViewInfo],
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = connection.id;
        let is_loading = matches!(
            self.active_schema_state(id),
            None | Some(SchemaState::Loading)
        );
        let schema_filter = self.schema_filter.clone();
        let tree_state = self.active_tree_state(id);

        v_flex()
            .id(("database-explorer", id.0))
            .size_full()
            .min_w_0()
            .child(
                v_flex()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                Label::new("Schema")
                                    .size(LabelSize::Small)
                                    .weight(FontWeight::BOLD),
                            )
                            .child(
                                Badge::new()
                                    .count(tables.len() + views.len())
                                    .with_size(Size::XSmall),
                            ),
                    )
                    .child(
                        Input::new(&schema_filter)
                            .bordered(true)
                            .cleanable(true)
                            .with_size(Size::Medium),
                    )
                    .child(
                        Label::new(if is_loading {
                            "Loading schema…"
                        } else {
                            "Schema loaded"
                        })
                        .size(LabelSize::XSmall)
                        .color(Color::Muted),
                    ),
            )
            .child(
                div()
                    .id(("database-explorer-scroll", id.0))
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .child(self.render_schema_tree(id, tree_state)),
            )
    }

    fn render_schema_tree(
        &self,
        id: ConnectionId,
        tree_state: Option<gpui::Entity<TreeState>>,
    ) -> AnyElement {
        let Some(tree_state) = tree_state else {
            return v_flex()
                .w_full()
                .items_center()
                .gap_2()
                .py_6()
                .child(
                    Label::new("No schema loaded")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element();
        };

        let (tables, views) = match self.active_schema_state(id) {
            Some(SchemaState::Loaded { tables, views }) => (tables.clone(), views.clone()),
            _ => Default::default(),
        };
        tree(&tree_state, move |ix, entry, is_selected, _window, cx| {
            schema_tree_row(ix, entry, is_selected, &tables, &views, cx)
        })
        .into_any_element()
    }
}

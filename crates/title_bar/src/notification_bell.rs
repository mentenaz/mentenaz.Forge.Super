//! The bell next to the user menu, and the list it opens.

use std::time::Duration;

use forge_notifications::{Entry, Kind, Notifications};
use gpui::{Anchor, DismissEvent, EventEmitter, FocusHandle, Focusable, Subscription};
use ui::{PopoverMenu, Tooltip, prelude::*};

pub fn render(cx: &App) -> impl IntoElement {
    let unread = forge_notifications::unread_count(cx);
    div()
        .relative()
        .child(
            PopoverMenu::new("notification-bell")
                .anchor(Anchor::TopRight)
                .trigger_with_tooltip(
                    IconButton::new("notification-bell-button", IconName::Bell)
                        .icon_size(IconSize::Small),
                    Tooltip::text("Notifications"),
                )
                .menu(|_, cx| Some(cx.new(NotificationList::new))),
        )
        .when(unread > 0, |this| {
            this.child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .right(px(-3.))
                    .min_w(px(12.))
                    .h(px(12.))
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(cx.theme().status().error)
                    .text_size(px(9.))
                    .line_height(px(12.))
                    .text_color(gpui::white())
                    .child(unread.to_string()),
            )
        })
}

struct NotificationList {
    focus_handle: FocusHandle,
    /// What was unread when the list opened, so it stays marked while open.
    new_ids: Vec<u64>,
    _subscription: Subscription,
}

impl NotificationList {
    fn new(cx: &mut Context<Self>) -> Self {
        let new_ids = forge_notifications::all(cx)
            .iter()
            .filter(|entry| entry.unread)
            .map(|entry| entry.id)
            .collect();
        forge_notifications::mark_all_read(cx);
        Self {
            focus_handle: cx.focus_handle(),
            new_ids,
            _subscription: cx.observe_global::<Notifications>(|_, cx| {
                // It arrived with the list open, so it has been seen.
                forge_notifications::mark_all_read(cx);
                cx.notify();
            }),
        }
    }

    fn render_entry(&self, entry: Entry, cx: &mut Context<Self>) -> AnyElement {
        let id = entry.id;
        let (icon, color) = match entry.kind {
            Kind::Info => (IconName::Info, Color::Muted),
            Kind::Success => (IconName::Check, Color::Success),
            Kind::Error => (IconName::Warning, Color::Error),
        };
        let age = age(entry.at.elapsed());
        let detail = match &entry.detail {
            Some(detail) => format!("{detail} · {age}"),
            None => age,
        };
        let is_new = self.new_ids.contains(&id);
        let on_open = entry.on_open;

        h_flex()
            .id(("notification", id))
            .w_full()
            .items_start()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_sm()
            .when(is_new, |this| this.bg(cx.theme().colors().element_selected))
            .when_some(on_open, |this, on_open| {
                this.cursor_pointer()
                    .hover(|style| style.bg(cx.theme().colors().element_hover))
                    .on_click(cx.listener(move |_, _, window, cx| {
                        cx.emit(DismissEvent);
                        let on_open = on_open.clone();
                        // Once the list has closed and given the focus back.
                        window.defer(cx, move |window, cx| on_open(window, cx));
                    }))
            })
            .child(Icon::new(icon).size(IconSize::Small).color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(entry.title).size(LabelSize::Small))
                    .child(
                        Label::new(detail)
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    ),
            )
            .child(
                IconButton::new(("dismiss-notification", id), IconName::Close)
                    .icon_size(IconSize::XSmall)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        forge_notifications::dismiss(id, cx);
                    }),
            )
            .into_any_element()
    }
}

fn age(elapsed: Duration) -> String {
    match elapsed.as_secs() {
        0..60 => "just now".to_string(),
        seconds @ 60..3600 => format!("{}m ago", seconds / 60),
        seconds => format!("{}h ago", seconds / 3600),
    }
}

impl EventEmitter<DismissEvent> for NotificationList {}

impl Focusable for NotificationList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for NotificationList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entries = forge_notifications::all(cx);
        let is_empty = entries.is_empty();

        v_flex()
            .track_focus(&self.focus_handle)
            .elevation_2(cx)
            .w(px(340.))
            .p_1()
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .child(
                h_flex()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .child(Label::new("Notifications").size(LabelSize::Small))
                    .when(!is_empty, |this| {
                        this.child(
                            Button::new("clear-notifications", "Clear all")
                                .label_size(LabelSize::Small)
                                .on_click(|_, _, cx| forge_notifications::clear(cx)),
                        )
                    }),
            )
            .child(
                v_flex()
                    .id("notification-entries")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .when(is_empty, |this| {
                        this.child(
                            div().px_2().py_1().child(
                                Label::new("No notifications")
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            ),
                        )
                    })
                    .children(
                        forge_notifications::grouped(entries)
                            .into_iter()
                            .flat_map(|(source, entries)| {
                                let heading = div()
                                    .px_2()
                                    .pt_1()
                                    .child(
                                        Label::new(source.title())
                                            .size(LabelSize::XSmall)
                                            .color(Color::Muted),
                                    )
                                    .into_any_element();
                                let rows: Vec<_> = entries
                                    .into_iter()
                                    .map(|entry| self.render_entry(entry, cx))
                                    .collect();
                                std::iter::once(heading).chain(rows)
                            })
                            .collect::<Vec<_>>(),
                    ),
            )
    }
}

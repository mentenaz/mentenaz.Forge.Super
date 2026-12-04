//! Offers a reload when the `services` settings no longer match what this run started with.

use gpui::{App, AppContext as _};
use settings::{Settings as _, SettingsStore};
use workspace::notifications::simple_message_notification::MessageNotification;
use workspace::notifications::{NotificationId, dismiss_app_notification, show_app_notification};

struct ServiceReload;

pub fn init(cx: &mut App) {
    let mut last = *forge_services::ServicesSettings::get_global(cx);
    cx.observe_global::<SettingsStore>(move |cx| {
        let wanted = *forge_services::ServicesSettings::get_global(cx);
        // Only when these settings changed, so that a dismissed offer stays dismissed.
        if wanted == last {
            return;
        }
        last = wanted;
        let id = NotificationId::unique::<ServiceReload>();
        if forge_services::reload_pending(cx) {
            show_app_notification(id, cx, |cx| {
                cx.new(|cx| {
                    MessageNotification::new(
                        "Reload to apply the change to Forge's language services.",
                        cx,
                    )
                    .primary_message("Reload")
                    .primary_on_click(|_, cx| workspace::reload(cx))
                })
            });
        } else {
            dismiss_app_notification(&id, cx);
        }
    })
    .detach();
}

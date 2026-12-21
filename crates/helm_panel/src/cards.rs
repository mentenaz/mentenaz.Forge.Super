//! The cards Helm's home, profile and organization screens are made of.

use super::*;

/// "1 repository", "3 repositories".
pub(super) fn counted(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The picture at the left of a card.
pub(super) enum CardPicture {
    /// An icon on a tinted tile.
    Icon(Icon),
    /// Someone's own picture, by their GitHub name.
    Avatar(String),
}

/// A clickable card. `danger` is for what cannot be undone or signs out.
/// The caller adds the click, and says how the card shares its row.
pub(super) fn nav_card(
    id: impl Into<SharedString>,
    picture: CardPicture,
    title: impl Into<SharedString>,
    description: Option<String>,
    danger: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let accent = if danger { theme.danger } else { theme.primary };
    let title_color = if danger {
        theme.danger
    } else {
        theme.foreground
    };
    let picture = match picture {
        CardPicture::Icon(icon) => div()
            .size_7()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .bg(accent.opacity(0.15))
            .text_color(accent)
            .child(icon)
            .into_any_element(),
        // GitHub serves anyone's picture, an organization's too, at this
        // address.
        CardPicture::Avatar(login) => github_avatar(
            &format!("https://github.com/{login}.png"),
            &login,
            AVATAR_SIZE.max(28.),
        )
        .into_any_element(),
    };
    h_flex()
        .id(id.into())
        .min_w_0()
        .gap_2()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .cursor_pointer()
        .hover(|card| card.border_color(accent).bg(theme.list_hover).shadow_md())
        .active(|card| card.bg(theme.list_active))
        .child(picture)
        .child(
            v_flex()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .font_semibold()
                        .text_color(title_color)
                        .child(title.into()),
                )
                .children(description.map(|description| {
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(description)
                })),
        )
}

/// Cards two to a row, sharing its width. One left without a partner takes
/// the whole row.
pub(super) fn card_rows(cards: Vec<gpui::Stateful<gpui::Div>>) -> Vec<gpui::Div> {
    let mut cards = cards.into_iter().peekable();
    let mut rows = Vec::new();
    while cards.peek().is_some() {
        rows.push(
            h_flex()
                .w_full()
                .items_stretch()
                .gap_2()
                // Sharing the width is for cards in a row only: in a column
                // it would stretch them down the panel.
                .children(cards.by_ref().take(2).map(|card| card.flex_1())),
        );
    }
    rows
}

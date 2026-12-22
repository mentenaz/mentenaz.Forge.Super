//! Reacting to a comment on a line.

use super::*;

impl PullReviewItem {
    pub(super) fn toggle_reaction(
        &mut self,
        comment: u64,
        content: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.viewer.is_empty() {
            return;
        }
        self.reaction_picking = None;
        cx.notify();
        let owner = self.target.owner.clone();
        let name = self.target.repo_name.clone();
        let login = self.viewer.to_string();
        let gh_state = self.gh_state.clone();
        cx.spawn(async move |this, cx| {
            let done = on_tokio(async move {
                gh_toggle_reaction(&owner, &name, true, comment, content, &login, &gh_state).await
            })
            .await;
            this.update(cx, |this, cx| match done {
                Ok(()) => this.reload_comments(cx),
                Err(error) => {
                    this.comment_notice = Some(format!("Could not react: {error}").into());
                    cx.notify();
                }
            })
            .log_err();
        })
        .detach();
    }
}

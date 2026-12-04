//! Which of Helm's actions the account may use on the repository in view, so that the ones GitHub
//! would refuse are disabled beforehand, with the reason.
//!
//! A control is disabled only when GitHub said what the account may do and that does not cover it.
//! When it did not say (some tokens get no permissions in the answer), everything stays enabled and
//! GitHub's own refusal is shown, as before.
//!
//! The levels follow GitHub's repository roles. Reading, commenting and creating a pull request
//! (possible from a fork) need none of them.

use helm_backend::github::{Pull, RepoPermissions};

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Need {
    /// Close or reopen someone else's pull request.
    Triage,
    /// Merge, release, edit someone else's pull request, list collaborators, see traffic.
    Push,
    /// Edit the repository: maintainers may change some of it.
    Maintain,
    /// Manage who has access.
    Admin,
}

impl Need {
    pub(super) fn reason(self) -> &'static str {
        match self {
            Need::Triage => "Needs triage access to this repository",
            Need::Push => "Needs write access to this repository",
            Need::Maintain => "Needs maintain or admin access to this repository",
            Need::Admin => "Needs admin access to this repository",
        }
    }
}

/// Under a personal account a repository has its owner and collaborators with write access;
/// the other roles exist only in organisations, and GitHub refuses a change to them.
pub(super) const PERSONAL_ROLES: &str = "Personal repositories give collaborators write access";
pub(super) const OWNER_ACCESS: &str = "The owner's access can't be changed";

/// A role as GitHub's website names it. The API takes `pull` and `push` but reports `read` and
/// `write`; an organisation's own role names are left as they are.
pub(super) fn role_label(role: &str) -> &str {
    match role {
        "pull" | "read" => "Read",
        "triage" => "Triage",
        "push" | "write" => "Write",
        "maintain" => "Maintain",
        "admin" => "Admin",
        other => other,
    }
}

/// Whether the permissions are known and fall short of `need`.
fn lacks(permissions: Option<&RepoPermissions>, need: Need) -> bool {
    let Some(p) = permissions else {
        return false;
    };
    // Nothing at all set says nothing: an account that sees a repository can at least read it.
    if !(p.pull || p.triage || p.push || p.maintain || p.admin) {
        return false;
    }
    // Each role includes the ones below it.
    let admin = p.admin;
    let maintain = admin || p.maintain;
    let push = maintain || p.push;
    let triage = push || p.triage;
    !match need {
        Need::Triage => triage,
        Need::Push => push,
        Need::Maintain => maintain,
        Need::Admin => admin,
    }
}

/// An author may edit, close and reopen their own pull request whatever their role.
fn pull_lacks(
    permissions: Option<&RepoPermissions>,
    author: Option<&str>,
    signed_in: Option<&str>,
    need: Need,
) -> bool {
    let own = matches!((author, signed_in), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b));
    !own && lacks(permissions, need)
}

impl HelmPanel {
    /// Why the account may not do what `need` covers on the repository in view; `None` when it
    /// may, or GitHub did not say.
    pub(super) fn denied(&self, need: Need) -> Option<&'static str> {
        let permissions = self.selected_repo.as_ref()?.permissions.as_ref();
        lacks(permissions, need).then(|| need.reason())
    }

    /// Whether the repository in view belongs to a person rather than an organisation. `false`
    /// when GitHub did not say.
    pub(super) fn is_personal_repository(&self) -> bool {
        self.selected_repo
            .as_ref()
            .is_some_and(|repo| repo.owner.kind.as_deref() == Some("User"))
    }

    pub(super) fn is_repository_owner(&self, login: &str) -> bool {
        self.selected_repo
            .as_ref()
            .is_some_and(|repo| repo.owner.login.eq_ignore_ascii_case(login))
    }

    /// As [`Self::denied`], for an action on `pull` that its author may always take.
    pub(super) fn denied_on_pull(&self, pull: &Pull, need: Need) -> Option<&'static str> {
        let permissions = self.selected_repo.as_ref()?.permissions.as_ref();
        let author = pull.user.as_ref().map(|user| user.login.as_str());
        pull_lacks(permissions, author, self.signed_in_login(), need).then(|| need.reason())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(name: &str) -> RepoPermissions {
        let mut p = RepoPermissions::default();
        p.pull = true;
        match name {
            "triage" => p.triage = true,
            "push" => p.push = true,
            "maintain" => p.maintain = true,
            "admin" => p.admin = true,
            _ => {}
        }
        p
    }

    const NEEDS: [Need; 4] = [Need::Triage, Need::Push, Need::Maintain, Need::Admin];

    #[test]
    fn each_role_includes_the_ones_below() {
        for (name, allowed) in [
            ("read", 0),
            ("triage", 1),
            ("push", 2),
            ("maintain", 3),
            ("admin", 4),
        ] {
            let permissions = role(name);
            for (index, need) in NEEDS.into_iter().enumerate() {
                assert_eq!(
                    lacks(Some(&permissions), need),
                    index >= allowed,
                    "{name} {need:?}"
                );
            }
        }
    }

    #[test]
    fn nothing_is_disabled_when_github_did_not_say() {
        for need in NEEDS {
            assert!(!lacks(None, need));
            assert!(!lacks(Some(&RepoPermissions::default()), need));
        }
    }

    #[test]
    fn roles_are_named_as_on_the_website() {
        for (api, shown) in [
            ("pull", "Read"),
            ("read", "Read"),
            ("push", "Write"),
            ("write", "Write"),
            ("admin", "Admin"),
            ("security-lead", "security-lead"),
        ] {
            assert_eq!(role_label(api), shown);
        }
    }

    #[test]
    fn an_author_keeps_their_own_pull_request() {
        let read = role("read");
        let check = |author, me| pull_lacks(Some(&read), author, me, Need::Push);
        assert!(!check(Some("Frank"), Some("frank")));
        assert!(check(Some("someone"), Some("frank")));
        assert!(check(None, Some("frank")));
        assert!(check(Some("frank"), None));
    }
}

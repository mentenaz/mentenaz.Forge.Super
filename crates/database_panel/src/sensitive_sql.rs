//! Spots SQL that carries a password, so the workbench does not write it to
//! disk. It goes by the usual forms, so it is a safeguard and not a guarantee.

use std::sync::LazyLock;

use regex::Regex;

static PASSWORD_FORMS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
        # MySQL and Oracle
        \bidentified \s+ (by \b | with \s+ \S+ \s+ (by|as) \b)
        | \bset \s+ password \b
        # PASSWORD 'x', PASSWORD = N'x', PASSWORD $$x$$
        | \b (old_|new_)? password (\s+ | \s* = \s*) [ne]? ['"$]
        # MySQL's PASSWORD('x')
        | \bpassword \s* \( \s* ['"]
        # A connection string: password=x
        | \bpassword= [^\s'";]
        # SQL Server credentials and login procedures
        | \bsecret \s* = \s* n? '
        | \bsp_(addlogin|password|setapprole) \b
        "#,
    )
    .ok()
});

pub(crate) fn contains_password(sql: &str) -> bool {
    PASSWORD_FORMS
        .as_ref()
        .is_some_and(|forms| forms.is_match(sql))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_that_set_a_password_are_spotted() {
        for sql in [
            "CREATE USER app WITH PASSWORD 'secret'",
            "alter role app encrypted password 'secret';",
            "ALTER USER app PASSWORD $$secret$$",
            "CREATE LOGIN app WITH PASSWORD = N'secret'",
            "ALTER LOGIN app WITH PASSWORD = 'new' OLD_PASSWORD = 'old'",
            "CREATE USER 'app'@'%' IDENTIFIED BY 'secret'",
            "ALTER USER app IDENTIFIED WITH mysql_native_password BY 'secret'",
            "CREATE USER app IDENTIFIED BY secret",
            "SET PASSWORD FOR app = 'secret'",
            "UPDATE users SET password = 'secret' WHERE id = 1",
            "SELECT dblink_connect('host=db password=secret')",
            "CREATE DATABASE SCOPED CREDENTIAL c WITH IDENTITY = 'x', SECRET = 'y'",
            "EXEC sp_addlogin 'app', 'secret'",
            "SELECT 1;\nCREATE USER app\n  WITH PASSWORD\n  'secret';",
        ] {
            assert!(contains_password(sql), "missed: {sql}");
        }
    }

    #[test]
    fn ordinary_statements_are_left_alone() {
        for sql in [
            "SELECT id, password FROM users",
            "CREATE TABLE users (id int, password text, password_hash varchar(64))",
            "SELECT * FROM users WHERE password IS NULL",
            "UPDATE users SET password_changed_at = now()",
            "INSERT INTO fields (name) VALUES ('password')",
            "ALTER ROLE app PASSWORD NULL",
        ] {
            assert!(!contains_password(sql), "flagged: {sql}");
        }
    }
}

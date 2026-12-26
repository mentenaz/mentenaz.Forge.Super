//! "Format SQL", on top of the `sqlformat` crate.

/// The text with everything a formatter may change removed: letter case and
/// the white space outside quotes. Operators are kept apart from their
/// neighbours, so splitting one (`->>` into `- >>`) shows up.
fn significant(sql: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut token_is_word = false;
    let mut quote = None;
    let mut characters = sql.chars().peekable();
    while let Some(character) = characters.next() {
        if let Some(closing) = quote {
            token.push(character);
            if character == closing {
                quote = None;
                tokens.push(std::mem::take(&mut token));
            }
            continue;
        }
        // A comment is one piece: an apostrophe in it opens no string, and
        // code moved onto a line comment's line shows up.
        let line_comment = character == '-' && characters.peek() == Some(&'-');
        let block_comment = character == '/' && characters.peek() == Some(&'*');
        if line_comment || block_comment {
            if !token.is_empty() {
                tokens.push(std::mem::take(&mut token));
            }
            let mut comment = String::from(character);
            for next in characters.by_ref() {
                if line_comment && next == '\n' {
                    break;
                }
                comment.push(next);
                if block_comment && comment.len() > 3 && comment.ends_with("*/") {
                    break;
                }
            }
            tokens.push(comment.trim_end().to_string());
            continue;
        }
        let is_word = character.is_alphanumeric() || character == '_';
        let is_single = matches!(character, '(' | ')' | ',' | ';');
        let starts_quote = matches!(character, '\'' | '"' | '`');
        if !token.is_empty()
            && (character.is_whitespace() || starts_quote || is_single || is_word != token_is_word)
        {
            tokens.push(std::mem::take(&mut token));
        }
        if starts_quote {
            quote = Some(character);
            token.push(character);
        } else if is_single {
            tokens.push(character.to_string());
        } else if !character.is_whitespace() {
            token_is_word = is_word;
            token.extend(character.to_lowercase());
        }
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    tokens
}

/// Whether `sql` holds a `$$` or `$tag$` delimiter.
fn has_dollar_quote(sql: &str) -> bool {
    let pieces: Vec<&str> = sql.split('$').collect();
    // A delimiter is two `$` with a tag, or nothing, between them. `$1` is a
    // parameter: a tag cannot start with a digit.
    pieces
        .iter()
        .skip(1)
        .take(pieces.len().saturating_sub(2))
        .any(|tag| {
            !tag.starts_with(|first: char| first.is_ascii_digit())
                && tag.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
}

/// `sql` laid out over lines with upper-case keywords, or `None` when there
/// is nothing to change or the result would not mean the same thing.
pub(crate) fn format_sql(sql: &str) -> Option<String> {
    // The formatter does not see `$$ … $$` as a string and would rewrite a
    // function body.
    if has_dollar_quote(sql) {
        return None;
    }
    let formatted = sqlformat::format(
        sql,
        &sqlformat::QueryParams::None,
        sqlformat::FormatOptions {
            indent: sqlformat::Indent::Spaces(4),
            uppercase: true,
            lines_between_queries: 2,
        },
    );
    let expected = significant(sql);
    // PostgreSQL casts read better closed up.
    [formatted.replace(" :: ", "::"), formatted]
        .into_iter()
        .find(|candidate| candidate != sql && significant(candidate) == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lays_out_a_query() {
        let formatted = format_sql("select id, name from authors where id = 1").expect("formatted");
        assert!(formatted.starts_with("SELECT\n"), "{formatted}");
        assert!(formatted.contains("\nFROM\n"), "{formatted}");
    }

    #[test]
    fn casts_stay_closed_up_and_function_bodies_are_left_alone() {
        let formatted = format_sql("select total::numeric from t").expect("formatted");
        assert!(formatted.contains("total::numeric"), "{formatted}");
        assert_eq!(
            format_sql("create function f() returns int as $$ select 1; $$ language sql"),
            None
        );
        assert_eq!(format_sql("select $body$a  b$body$"), None);
        assert!(format_sql("select a from t where b = $1 and c = $2").is_some());
    }

    #[test]
    fn an_apostrophe_in_a_comment_does_not_stop_formatting() {
        assert!(format_sql("select a, b from t -- it's fine\n").is_some());
        assert!(format_sql("/* don't */ select a from t").is_some());
    }

    #[test]
    fn never_changes_what_a_query_means() {
        for sql in [
            "select 'two  spaces; and -- not a comment' from t",
            "select data->>'name', total::numeric from t where a != b and c <> d",
            "select 1 -- trailing note\nfrom t",
            "create function f() returns int as $$ select 1; $$ language sql",
            "select * from [Order Details] where x >= 1",
        ] {
            let result = format_sql(sql).unwrap_or_else(|| sql.to_string());
            assert_eq!(significant(&result), significant(sql), "{sql}");
        }
    }

    #[test]
    fn a_split_operator_is_noticed() {
        assert_ne!(significant("a ->> 'b'"), significant("a - >> 'b'"));
        assert_ne!(significant("a::int"), significant("a: :int"));
        assert_eq!(significant("SELECT  a"), significant("select a"));
    }
}

//! Minimal SQL script splitter.
//!
//! `sqlx::query` uses the extended query protocol, which accepts exactly
//! **one** statement per call — so a multi-statement script has to be split
//! before it can be executed statement by statement.
//!
//! Naive `script.split(';')` is wrong: `;` also appears inside PL/pgSQL
//! bodies (`CREATE FUNCTION ... AS $$ ... $$`), inside `DO $$ ... $$`
//! blocks, inside string literals and inside quoted identifiers. Splitting
//! naively chops a function body into fragments that each fail to parse:
//!
//! ```text
//! ERROR: unterminated dollar-quoted string at or near "$$
//! BEGIN
//!     NEW.updated_at = now()"
//! ERROR: syntax error at or near "RETURN"
//! ```
//!
//! [`split_statements`] understands every context in which `;` is not a
//! statement terminator and returns clean single statements.

/// Split a SQL script into individual statements.
///
/// Recognised non-terminator contexts:
///
/// | context | example |
/// |---|---|
/// | single-quoted literal | `'a;b'` (with `''` escape) |
/// | E-string literal | `E'a\';b'` (backslash escape) |
/// | double-quoted identifier | `"weird;name"` (with `""` escape) |
/// | dollar-quoted string | `$$ ... ; ... $$`, `$tag$ ... ; ... $tag$` |
/// | line comment | `-- comment ; here` |
/// | block comment | `/* comment ; here */` (nestable) |
///
/// Trailing statements without a closing `;` are returned as well. Empty
/// fragments (comments / whitespace only) are dropped.
pub fn split_statements(script: &str) -> Vec<String> {
    let bytes = script.as_bytes();
    let mut statements = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'\'' => i = skip_single_quoted(bytes, i),
            b'"' => i = skip_double_quoted(bytes, i),
            b'-' if bytes.get(i + 1) == Some(&b'-') => i = skip_line_comment(bytes, i),
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = skip_block_comment(bytes, i),
            b'$' => {
                if let Some(tag) = dollar_quote_tag(bytes, i) {
                    i = skip_dollar_quoted(bytes, i, &tag);
                } else {
                    i += 1;
                }
            }
            b';' => {
                push_statement(&mut statements, &script[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    push_statement(&mut statements, &script[start..]);

    statements
}

/// Push a trimmed, non-empty fragment onto the statement list.
///
/// Comment-only fragments are dropped — they are not statements and
/// Postgres would answer them with an empty-query response.
fn push_statement(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !has_sql_content(trimmed) {
        return;
    }
    out.push(trimmed.to_string());
}

/// True when the fragment contains anything besides comments and
/// whitespace.
fn has_sql_content(fragment: &str) -> bool {
    let bytes = fragment.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => i = skip_single_quoted(bytes, i),
            b'"' => i = skip_double_quoted(bytes, i),
            b'-' if bytes.get(i + 1) == Some(&b'-') => i = skip_line_comment(bytes, i),
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = skip_block_comment(bytes, i),
            b'$' => {
                if let Some(tag) = dollar_quote_tag(bytes, i) {
                    i = skip_dollar_quoted(bytes, i, &tag);
                } else {
                    i += 1;
                }
            }
            c if c.is_ascii_whitespace() => i += 1,
            _ => return true,
        }
    }
    false
}

/// Skip a single-quoted literal starting at the opening quote `i`.
///
/// Returns the index just past the closing quote. `''` is an escaped quote.
/// A preceding `E`/`e` marks an escape string where `\'` also ends the
/// literal only if it is *not* an escape — backslash escapes apply there.
fn skip_single_quoted(bytes: &[u8], i: usize) -> usize {
    let escaped_string = is_escape_string(bytes, i);
    let mut j = i + 1;
    while j < bytes.len() {
        if escaped_string && bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'\'' {
            if bytes.get(j + 1) == Some(&b'\'') {
                j += 2;
                continue;
            }
            return j + 1;
        }
        j += 1;
    }
    j
}

/// True when the literal opening at `quote` is prefixed by `E`/`e` (an
/// escape string). Only the `E'...'` form is recognised — Postgres also
/// allows `U&'...'`, which does not use backslash escapes.
fn is_escape_string(bytes: &[u8], quote: usize) -> bool {
    if quote == 0 {
        return false;
    }
    let prev = bytes[quote - 1];
    if prev != b'E' && prev != b'e' {
        return false;
    }
    // The `E` must not be part of a longer identifier (`SOMEE'x'`).
    match quote.checked_sub(2).map(|p| bytes[p]) {
        Some(c) if c.is_ascii_alphanumeric() || c == b'_' => false,
        _ => true,
    }
}

/// Skip a double-quoted identifier starting at the opening quote `i`.
fn skip_double_quoted(bytes: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    while j < bytes.len() {
        if bytes[j] == b'"' {
            if bytes.get(j + 1) == Some(&b'"') {
                j += 2;
                continue;
            }
            return j + 1;
        }
        j += 1;
    }
    j
}

/// Skip a `--` line comment.
fn skip_line_comment(bytes: &[u8], i: usize) -> usize {
    let mut j = i + 2;
    while j < bytes.len() && bytes[j] != b'\n' {
        j += 1;
    }
    j
}

/// Skip a `/* ... */` block comment (nested in Postgres).
fn skip_block_comment(bytes: &[u8], i: usize) -> usize {
    let mut j = i + 2;
    let mut depth = 1usize;
    while j < bytes.len() && depth > 0 {
        if bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'*') {
            depth += 1;
            j += 2;
        } else if bytes[j] == b'*' && bytes.get(j + 1) == Some(&b'/') {
            depth -= 1;
            j += 2;
        } else {
            j += 1;
        }
    }
    j
}

/// Return the dollar-quote tag (`$$` or `$tag$`) starting at `i`, or `None`
/// when the `$` does not open a dollar-quoted string.
fn dollar_quote_tag(bytes: &[u8], i: usize) -> Option<String> {
    debug_assert_eq!(bytes[i], b'$');
    let mut j = i + 1;
    while j < bytes.len() {
        let c = bytes[j];
        if c == b'$' {
            return Some(String::from_utf8_lossy(&bytes[i..=j]).into_owned());
        }
        // A tag is an identifier: [A-Za-z_][A-Za-z0-9_]*
        if j == i + 1 {
            if !(c.is_ascii_alphabetic() || c == b'_') {
                return None;
            }
        } else if !(c.is_ascii_alphanumeric() || c == b'_') {
            return None;
        }
        j += 1;
    }
    None
}

/// Skip a dollar-quoted string starting at `i` with the given tag.
fn skip_dollar_quoted(bytes: &[u8], i: usize, tag: &str) -> usize {
    let tag_bytes = tag.as_bytes();
    let mut j = i + tag_bytes.len();
    while j < bytes.len() {
        if bytes[j] == b'$' && bytes[j..].starts_with(tag_bytes) {
            return j + tag_bytes.len();
        }
        j += 1;
    }
    j
}

#[cfg(test)]
mod tests {
    use super::split_statements;

    #[test]
    fn splits_plain_statements() {
        let stmts = split_statements("ALTER TABLE a ADD COLUMN b int; SELECT 1;");
        assert_eq!(stmts, vec!["ALTER TABLE a ADD COLUMN b int", "SELECT 1"]);
    }

    #[test]
    fn keeps_plpgsql_function_body_intact() {
        let script = r#"
CREATE OR REPLACE FUNCTION touch_updated_at()
RETURNS trigger AS $$
BEGIN
    NEW.updated_at = now();
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
DROP TRIGGER IF EXISTS watchlist_touch ON watchlist;
"#;
        let stmts = split_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].starts_with("CREATE OR REPLACE FUNCTION touch_updated_at()"));
        assert!(stmts[0].ends_with("$$ LANGUAGE plpgsql"));
        assert!(stmts[0].contains("NEW.updated_at = now();"));
        assert!(stmts[0].contains("RETURN NEW;"));
        assert_eq!(
            stmts[1],
            "DROP TRIGGER IF EXISTS watchlist_touch ON watchlist"
        );
    }

    #[test]
    fn keeps_do_block_intact() {
        let script = "DO $$ DECLARE x int; BEGIN SELECT 1; END; $$; SELECT 2;";
        let stmts = split_statements(script);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[1], "SELECT 2");
    }

    #[test]
    fn keeps_tagged_dollar_quote_intact() {
        let script = "CREATE FUNCTION f() RETURNS int AS $body$ SELECT 1; $body$ LANGUAGE sql;";
        let stmts = split_statements(script);
        assert_eq!(stmts.len(), 1);
        assert!(stmts[0].contains("SELECT 1;"));
    }

    #[test]
    fn ignores_semicolons_in_literals_and_identifiers() {
        let script = r#"INSERT INTO t VALUES ('a;b'); CREATE TABLE "x;y" (id int);"#;
        let stmts = split_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].contains("'a;b'"));
        assert!(stmts[1].contains("\"x;y\""));
    }

    #[test]
    fn ignores_semicolons_in_comments() {
        let script = "-- a; b\nSELECT 1; /* c; d */ SELECT 2;";
        let stmts = split_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].ends_with("SELECT 1"));
        assert!(stmts[1].ends_with("SELECT 2"));
    }

    #[test]
    fn handles_escaped_quote_inside_literal() {
        let script = "INSERT INTO t VALUES ('it''s; fine'); SELECT 2;";
        let stmts = split_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].contains("'it''s; fine'"));
    }

    #[test]
    fn drops_empty_fragments() {
        let stmts = split_statements(";;\n-- only a comment\n;\nSELECT 1;\n");
        assert_eq!(stmts, vec!["SELECT 1"]);
    }
}

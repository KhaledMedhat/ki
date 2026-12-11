//! Tiny per-line Rust highlighter.
// ponytail: line-by-line, so block comments and multi-line strings are not tracked. Swap for tree-sitter when other languages come.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Keyword,
    String,
    Function,
    Number,
    SelfKw,
    Comment,
}

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
    "where", "while",
];

pub fn highlight_rust(line: &str) -> Vec<(Range<usize>, Kind)> {
    let b = line.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            out.push((i..b.len(), Kind::Comment));
            break;
        } else if c == b'"' {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i = (i + 1).min(b.len());
            out.push((start..i, Kind::String));
        } else if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            out.push((start..i, Kind::Number));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let next = line[i..].trim_start().bytes().next();
            let kind = if KEYWORDS.contains(&word) {
                Some(Kind::Keyword)
            } else if word == "self" || word == "Self" {
                Some(Kind::SelfKw)
            } else if matches!(next, Some(b'(') | Some(b'!'))
                || word.as_bytes()[0].is_ascii_uppercase()
            {
                Some(Kind::Function) // Cursor Dark colours calls, macros and types alike
            } else {
                None
            };
            if let Some(k) = kind {
                out.push((start..i, k));
            }
        } else {
            // skip one whole UTF-8 char so ranges stay on char boundaries
            i += line[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_a_rust_line() {
        let line = r#"let n = foo(1, "a\"b"); // hi"#;
        let got: Vec<_> = highlight_rust(line)
            .into_iter()
            .map(|(r, k)| (&line[r], k))
            .collect();
        assert_eq!(
            got,
            [
                ("let", Kind::Keyword),
                ("foo", Kind::Function),
                ("1", Kind::Number),
                (r#""a\"b""#, Kind::String),
                ("// hi", Kind::Comment),
            ]
        );
        assert!(
            highlight_rust("é self")
                .iter()
                .any(|(_, k)| *k == Kind::SelfKw)
        );
    }
}

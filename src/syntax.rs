//! Syntax highlighting with tree-sitter, for the languages KI knows by file extension.

use std::{cell::RefCell, ops::Range, path::Path, sync::OnceLock};

use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Keyword,
    String,
    Function,
    Type,
    Number,
    SelfKw,
    Comment,
    Tag,
}

/// Capture names the grammars' queries use, longest match wins ("function.method"
/// counts as "function"), with what each is drawn as.
const NAMES: &[(&str, Kind)] = &[
    ("keyword", Kind::Keyword),
    ("operator", Kind::Keyword),
    ("string", Kind::String),
    ("escape", Kind::Number),
    ("function", Kind::Function),
    ("constructor", Kind::Type),
    ("type", Kind::Type),
    ("number", Kind::Number),
    ("constant", Kind::Number),
    ("boolean", Kind::Number),
    ("variable.builtin", Kind::SelfKw),
    ("variable.parameter", Kind::SelfKw),
    ("comment", Kind::Comment),
    ("tag", Kind::Tag),
    ("attribute", Kind::Type),
    ("property", Kind::Tag),
    ("label", Kind::SelfKw),
    ("module", Kind::Type),
    ("punctuation.special", Kind::Keyword),
    ("text.title", Kind::Function),
    ("text.literal", Kind::String),
    ("text.uri", Kind::Keyword),
    ("text.reference", Kind::SelfKw),
];

pub struct Lang {
    config: HighlightConfiguration,
}

type Make = fn() -> (&'static str, tree_sitter::Language, String);

/// File extensions and how to build each language.
const LANGS: &[(&[&str], Make)] = &[
    (&["rs"], || {
        (
            "Rust",
            tree_sitter_rust::LANGUAGE.into(),
            tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
        )
    }),
    (&["toml"], || {
        (
            "TOML",
            tree_sitter_toml_ng::LANGUAGE.into(),
            tree_sitter_toml_ng::HIGHLIGHTS_QUERY.into(),
        )
    }),
    (&["json", "jsonc"], || {
        (
            "JSON",
            tree_sitter_json::LANGUAGE.into(),
            tree_sitter_json::HIGHLIGHTS_QUERY.into(),
        )
    }),
    (&["js", "mjs", "cjs", "jsx"], || {
        let q = format!(
            "{}\n{}",
            tree_sitter_javascript::HIGHLIGHT_QUERY,
            tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
        );
        ("JavaScript", tree_sitter_javascript::LANGUAGE.into(), q)
    }),
    (&["ts", "mts", "cts"], || {
        let q = format!(
            "{}\n{}",
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
            tree_sitter_javascript::HIGHLIGHT_QUERY
        );
        (
            "TypeScript",
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            q,
        )
    }),
    (&["tsx"], || {
        let q = format!(
            "{}\n{}\n{}",
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
            tree_sitter_javascript::HIGHLIGHT_QUERY,
            tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
        );
        ("TSX", tree_sitter_typescript::LANGUAGE_TSX.into(), q)
    }),
    (&["py", "pyw"], || {
        (
            "Python",
            tree_sitter_python::LANGUAGE.into(),
            tree_sitter_python::HIGHLIGHTS_QUERY.into(),
        )
    }),
    (&["css"], || {
        (
            "CSS",
            tree_sitter_css::LANGUAGE.into(),
            tree_sitter_css::HIGHLIGHTS_QUERY.into(),
        )
    }),
    (&["html", "htm"], || {
        (
            "HTML",
            tree_sitter_html::LANGUAGE.into(),
            tree_sitter_html::HIGHLIGHTS_QUERY.into(),
        )
    }),
    // ponytail: block structure only (headings, code, lists); inline emphasis needs the inline grammar as an injection.
    (&["md", "markdown"], || {
        (
            "Markdown",
            tree_sitter_md::LANGUAGE.into(),
            tree_sitter_md::HIGHLIGHT_QUERY_BLOCK.into(),
        )
    }),
    (&["go"], || ("Go", tree_sitter_go::LANGUAGE.into(), tree_sitter_go::HIGHLIGHTS_QUERY.into())),
    (&["c", "h"], || ("C", tree_sitter_c::LANGUAGE.into(), tree_sitter_c::HIGHLIGHT_QUERY.into())),
    // The C++ query only adds to C's.
    (&["cpp", "cc", "cxx", "hpp", "hh", "hxx"], || {
        ("C++", tree_sitter_cpp::LANGUAGE.into(), format!("{}\n{}", tree_sitter_cpp::HIGHLIGHT_QUERY, tree_sitter_c::HIGHLIGHT_QUERY))
    }),
    (&["java"], || ("Java", tree_sitter_java::LANGUAGE.into(), tree_sitter_java::HIGHLIGHTS_QUERY.into())),
    (&["yaml", "yml"], || ("YAML", tree_sitter_yaml::LANGUAGE.into(), tree_sitter_yaml::HIGHLIGHTS_QUERY.into())),
    (&["cs"], || ("C#", tree_sitter_c_sharp::LANGUAGE.into(), tree_sitter_c_sharp::HIGHLIGHTS_QUERY.into())),
    (&["sh", "bash"], || {
        (
            "Shell",
            tree_sitter_bash::LANGUAGE.into(),
            tree_sitter_bash::HIGHLIGHT_QUERY.into(),
        )
    }),
];

static BUILT: [OnceLock<Option<Lang>>; LANGS.len()] = [const { OnceLock::new() }; LANGS.len()];

/// The language for a file, built the first time it is needed.
pub fn for_path(path: &Path) -> Option<&'static Lang> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let i = LANGS
        .iter()
        .position(|(exts, _)| exts.contains(&ext.as_str()))?;
    BUILT[i]
        .get_or_init(|| {
            let (name, lang, query) = LANGS[i].1();
            let mut config = HighlightConfiguration::new(lang, name, &query, "", "").ok()?;
            let names: Vec<&str> = NAMES.iter().map(|n| n.0).collect();
            config.configure(&names);
            Some(Lang { config })
        })
        .as_ref()
}

thread_local! {
    static HIGHLIGHTER: RefCell<Highlighter> = RefCell::new(Highlighter::new());
}

/// Byte ranges of `src` and their kinds, in order, not overlapping (innermost wins).
pub fn highlight(lang: &Lang, src: &str) -> Vec<(Range<usize>, Kind)> {
    HIGHLIGHTER.with_borrow_mut(|h| {
        let Ok(events) = h.highlight(&lang.config, src.as_bytes(), None, |_| None) else {
            return vec![];
        };
        let (mut out, mut stack) = (vec![], vec![]);
        for e in events {
            match e {
                Ok(HighlightEvent::HighlightStart(s)) => stack.push(NAMES[s.0].1),
                Ok(HighlightEvent::HighlightEnd) => {
                    stack.pop();
                }
                Ok(HighlightEvent::Source { start, end }) => {
                    if let Some(&k) = stack.last() {
                        out.push((start..end, k));
                    }
                }
                Err(_) => return vec![],
            }
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(path: &str, src: &str) -> Vec<(String, Kind)> {
        let lang = for_path(Path::new(path)).expect("language");
        highlight(lang, src)
            .into_iter()
            .map(|(r, k)| (src[r].to_string(), k))
            .collect()
    }

    #[test]
    fn every_language_builds() {
        for (exts, _) in LANGS {
            let p = format!("x.{}", exts[0]);
            assert!(for_path(Path::new(&p)).is_some(), "{p}");
        }
        assert!(for_path(Path::new("x.unknown")).is_none());
    }

    #[test]
    fn rust_and_a_multiline_comment() {
        let k = kinds("a.rs", "/* one\ntwo */ fn main() { let x = 1; }");
        assert!(k.contains(&("/* one\ntwo */".into(), Kind::Comment)));
        assert!(k.contains(&("fn".into(), Kind::Keyword)));
        assert!(k.contains(&("main".into(), Kind::Function)));
        assert!(k.contains(&("1".into(), Kind::Number)));
    }

    #[test]
    fn toml_and_python() {
        assert!(kinds("Cargo.toml", "name = \"ki\"").contains(&("\"ki\"".into(), Kind::String)));
        assert!(kinds("a.py", "def f():\n  return 2").contains(&("def".into(), Kind::Keyword)));
    }
}

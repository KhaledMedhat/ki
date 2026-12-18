//! Snippets: from extensions (`contributes.snippets`) and the user's own files in
//! `<config>/snippets` (`<language>.json`, or any `.code-snippets` with an optional
//! "scope"), offered with completions.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use serde_json::Value;

use crate::lsp::Item;

/// A snippet and the languages it is for (none: every language).
type Entry = (Vec<String>, Item);

static CACHE: Mutex<Option<(Instant, Vec<Entry>)>> = Mutex::new(None);

/// The user's snippets folder.
pub fn dir() -> PathBuf {
    crate::settings::config_dir().join("snippets")
}

/// Snippets for `lang` (a language id), with the file's name filled in.
pub fn items(lang: &str, file: &Path) -> Vec<Item> {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    // ponytail: read again every 5 s; a watcher would notice edits sooner.
    if cache.as_ref().is_none_or(|c| c.0.elapsed().as_secs() >= 5) {
        *cache = Some((Instant::now(), load()));
    }
    let name = file.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
    let base = file.file_stem().map_or(String::new(), |n| n.to_string_lossy().into_owned());
    let fill = |s: &str| {
        s.replace("${TM_FILENAME_BASE}", &base).replace("$TM_FILENAME_BASE", &base).replace("${TM_FILENAME}", &name).replace("$TM_FILENAME", &name)
    };
    cache.as_ref().map_or(vec![], |c| {
        c.1.iter()
            .filter(|(langs, _)| langs.is_empty() || langs.iter().any(|l| l == lang))
            .map(|(_, it)| Item { insert: fill(&it.insert), ..it.clone() })
            .collect()
    })
}

fn load() -> Vec<Entry> {
    let mut files: Vec<(Vec<String>, PathBuf)> = vec![];
    // Extensions: their record lists (language, file) pairs.
    let ext = crate::openvsx::dir();
    for e in std::fs::read_dir(&ext).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&std::fs::read_to_string(&p).unwrap_or_default()) else { continue };
        let id = v["id"].as_str().unwrap_or_default();
        for s in v["snippets"].as_array().into_iter().flatten() {
            if let (Some(l), Some(f)) = (s["language"].as_str(), s["path"].as_str()) {
                files.push((vec![l.to_string()], ext.join(id).join(f.trim_start_matches("./"))));
            }
        }
    }
    for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        let p = e.path();
        match p.extension().and_then(|x| x.to_str()) {
            Some("json") => files.push((vec![p.file_stem().unwrap_or_default().to_string_lossy().into_owned()], p)),
            Some("code-snippets") => files.push((vec![], p)),
            _ => {}
        }
    }
    files.into_iter().flat_map(|(langs, p)| parse(&std::fs::read_to_string(p).unwrap_or_default(), &langs)).collect()
}

/// One snippets file: {"Name": {"prefix", "body", "description", "scope"}}.
fn parse(src: &str, langs: &[String]) -> Vec<Entry> {
    let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&crate::theme::strip_jsonc(src)) else {
        return vec![];
    };
    let lines = |v: &Value| match v {
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"),
        v => v.as_str().unwrap_or_default().to_string(),
    };
    let mut out = vec![];
    for (name, s) in m {
        let body = lines(&s["body"]);
        if body.is_empty() {
            continue;
        }
        let scope: Vec<String> = match s["scope"].as_str() {
            Some(sc) => sc.split(',').map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
            None => langs.to_vec(),
        };
        let prefixes: Vec<String> = match &s["prefix"] {
            Value::Array(a) => a.iter().filter_map(Value::as_str).map(String::from).collect(),
            Value::String(p) => vec![p.clone()],
            _ => vec![name.clone()],
        };
        let about = s["description"].as_str().map_or(name.clone(), String::from);
        for p in prefixes {
            out.push((scope.clone(), Item {
                label: p.clone(),
                detail: about.clone(),
                insert: body.clone(),
                filter: p,
                kind: 15,
                snippet: true,
                edit_start: None,
                extra: vec![],
                raw: Value::Null,
            }));
        }
    }
    out
}

/// What a new snippets file starts with.
pub const TEMPLATE: &str = r#"{
  // Each snippet: a name, what you type, and what it becomes. $1, $2 are places Tab
  // goes to; ${1:name} has a default; $0 is where the cursor ends.
  // "Log a value": {
  //   "prefix": "log",
  //   "body": ["console.log($1);", "$0"],
  //   "description": "Log a value"
  // }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_snippet_files() {
        let src = r#"{
            // a comment
            "Log": { "prefix": ["log", "cl"], "body": ["console.log($1);", "$0"], "description": "Log it" },
            "Any": { "prefix": "fn", "body": "fn $1() {}", "scope": "rust, go" },
            "Empty": { "prefix": "x", "body": [] }
        }"#;
        let v = parse(src, &["javascript".to_string()]);
        assert_eq!(v.len(), 3);
        let log = v.iter().find(|e| e.1.label == "cl").unwrap();
        assert_eq!((log.0.as_slice(), log.1.insert.as_str(), log.1.detail.as_str()), (&["javascript".to_string()][..], "console.log($1);\n$0", "Log it"));
        let any = v.iter().find(|e| e.1.label == "fn").unwrap();
        assert_eq!(any.0, ["rust", "go"]);
    }
}

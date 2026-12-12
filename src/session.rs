//! What was open in a project last time (tabs, cursors, sidebar), so KI reopens it.
//! One small JSON file per project in `%APPDATA%\ki\sessions`.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

#[derive(Debug, PartialEq, Default)]
pub struct Session {
    /// Open files with their cursor (row, col).
    pub tabs: Vec<(PathBuf, usize, usize)>,
    pub active: Option<usize>,
    pub sidebar: bool,
}

fn file(root: &Path) -> PathBuf {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    root.to_string_lossy().to_lowercase().hash(&mut h);
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("ki")
        .join("sessions")
        .join(format!("{:x}.json", h.finish()))
}

impl Session {
    pub fn to_json(&self) -> String {
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|(p, r, c)| json!({ "path": p, "row": r, "col": c }))
            .collect();
        json!({ "tabs": tabs, "active": self.active, "sidebar": self.sidebar }).to_string()
    }

    pub fn parse(text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        let n = |x: &Value| x.as_u64().unwrap_or(0) as usize;
        Some(Self {
            tabs: v["tabs"]
                .as_array()?
                .iter()
                .filter_map(|t| {
                    Some((
                        PathBuf::from(t["path"].as_str()?),
                        n(&t["row"]),
                        n(&t["col"]),
                    ))
                })
                .collect(),
            active: v["active"].as_u64().map(|a| a as usize),
            sidebar: v["sidebar"].as_bool().unwrap_or(true),
        })
    }

    pub fn load(root: &Path) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(file(root)).ok()?)
    }

    /// Writes `json` (from `to_json`) for `root`. Errors are dropped: a lost session is harmless.
    pub fn save(root: &Path, json: &str) {
        let f = file(root);
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(f, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let s = Session {
            tabs: vec![(PathBuf::from(r"C:\p\a.rs"), 3, 7)],
            active: Some(0),
            sidebar: false,
        };
        assert_eq!(Session::parse(&s.to_json()), Some(s));
        assert_eq!(Session::parse("nope"), None);
    }
}

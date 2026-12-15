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
    /// More folders shown in the tree beside the project (a multi-folder workspace).
    pub folders: Vec<PathBuf>,
    /// Extensions' pages to bring back (`ExtHostUi::ext_session`).
    pub ext: Value,
}

/// The name a project's own files go by in KI's folder.
pub fn project_key(root: &Path) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    root.to_string_lossy().to_lowercase().hash(&mut h);
    format!("{:x}", h.finish())
}

fn file(root: &Path) -> PathBuf {
    crate::settings::config_dir()
        .join("sessions")
        .join(format!("{}.json", project_key(root)))
}

impl Session {
    pub fn to_json(&self) -> String {
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|(p, r, c)| json!({ "path": p, "row": r, "col": c }))
            .collect();
        json!({ "tabs": tabs, "active": self.active, "sidebar": self.sidebar, "folders": self.folders, "ext": self.ext }).to_string()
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
            folders: v["folders"]
                .as_array()
                .map(|a| a.iter().filter_map(|f| Some(PathBuf::from(f.as_str()?))).collect())
                .unwrap_or_default(),
            ext: v["ext"].clone(),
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
            folders: vec![PathBuf::from(r"D:\other")],
            ext: json!({ "panels": [{ "viewType": "x", "state": { "n": 2 } }], "views": {} }),
        };
        assert_eq!(Session::parse(&s.to_json()), Some(s));
        assert_eq!(Session::parse("nope"), None);
    }
}

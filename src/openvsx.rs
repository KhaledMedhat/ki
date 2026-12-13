//! Colour and file-icon themes from Open VSX (open-vsx.org), the open registry of VS Code
//! extensions. KI only takes a theme's colours or pictures: it downloads the .vsix, turns each
//! colour theme into a KI palette (kept as JSON in `themes/`) and keeps an icon theme's
//! mapping and pictures in `themes/<id>/`. No extension code runs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde_json::{Value, json};

use crate::servers::{fetch, fetch_text, unpack};
use crate::settings::config_dir;
use crate::theme::{Palette, strip_jsonc};

const API: &str = "https://open-vsx.org/api";

/// A theme extension, found by a search or installed.
#[derive(Clone, Debug, Default)]
pub struct Item {
    /// "namespace.name"
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub about: String,
    pub version: String,
    pub downloads: u64,
    pub rating: Option<f64>,
    pub verified: bool,
    /// The .vsix to download.
    pub download: String,
    /// Its icon on disk, once fetched.
    pub icon: Option<PathBuf>,
    /// A colour or icon theme (what KI can use); anything else runs only in VS Code.
    pub theme: bool,
}

/// What its page shows besides the search result.
#[derive(Clone, Debug, Default)]
pub struct Details {
    pub license: String,
    pub repository: String,
    pub homepage: String,
    pub updated: String,
    pub reviews: u64,
    pub readme: Vec<String>,
}

pub fn dir() -> PathBuf {
    config_dir().join("themes")
}

fn icon_path(id: &str) -> PathBuf {
    dir().join("icons").join(format!("{id}.png"))
}

/// A query for a URL.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn item(e: &Value) -> Option<Item> {
    let (ns, name) = (e["namespace"].as_str()?, e["name"].as_str()?);
    let id = format!("{ns}.{name}");
    Some(Item {
        name: e["displayName"].as_str().filter(|s| !s.is_empty()).unwrap_or(name).into(),
        publisher: ns.into(),
        about: e["description"].as_str().unwrap_or("").into(),
        version: e["version"].as_str().unwrap_or("").into(),
        downloads: e["downloadCount"].as_u64().unwrap_or(0),
        rating: e["averageRating"].as_f64(),
        verified: e["verified"].as_bool().unwrap_or(false),
        download: e.pointer("/files/download").and_then(Value::as_str)?.into(),
        icon: icon_path(&id).is_file().then(|| icon_path(&id)),
        theme: false,
        id,
    })
}

/// Extensions matching `q`, best match first, themes marked (an empty `q`: the most
/// downloaded themes). Fetches their icons too, so the list shows complete.
pub fn search(q: &str) -> Result<Vec<Item>, String> {
    let get = |url: String, theme: bool| -> Result<Vec<(Item, Option<String>)>, String> {
        let v: Value = serde_json::from_str(&fetch_text(&url)?).map_err(|e| e.to_string())?;
        Ok(v["extensions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| !e["deprecated"].as_bool().unwrap_or(false))
            // Product-icon themes (VS Code's own UI icons) mean nothing in KI.
            .filter(|e| !format!("{} {}", e["name"], e["displayName"]).to_lowercase().contains("product icon"))
            .filter_map(|e| {
                let mut it = item(e)?;
                it.theme = theme;
                Some((it, e.pointer("/files/icon").and_then(Value::as_str).map(String::from)))
            })
            .collect())
    };
    let q = enc(q.trim());
    let themes = get(format!("{API}/-/search?query={q}&category=Themes&size=30&sortBy=downloadCount&sortOrder=desc"), true)?;
    let found = if q.is_empty() {
        themes
    } else {
        // Everything on Open VSX, by relevance; the theme search says which are themes.
        let mut all = get(format!("{API}/-/search?query={q}&size=40"), false)?;
        for (it, _) in &mut all {
            it.theme = themes.iter().any(|(t, _)| t.id == it.id);
        }
        let extra: Vec<_> = themes.into_iter().filter(|(t, _)| !all.iter().any(|(a, _)| a.id == t.id)).collect();
        all.extend(extra);
        all
    };
    std::fs::create_dir_all(dir().join("icons")).ok();
    let handles: Vec<_> = found
        .iter()
        .filter(|(it, url)| it.icon.is_none() && url.is_some())
        .map(|(it, url)| {
            let (to, url) = (icon_path(&it.id), url.clone().unwrap());
            std::thread::spawn(move || fetch(&url, &to))
        })
        .collect();
    for h in handles {
        let _ = h.join();
    }
    Ok(found
        .into_iter()
        .map(|(mut it, _)| {
            it.icon = icon_path(&it.id).is_file().then(|| icon_path(&it.id));
            it
        })
        .collect())
}

/// License, links, last update and the start of the readme.
pub fn details(id: &str) -> Result<Details, String> {
    let (ns, name) = id.split_once('.').ok_or("bad id")?;
    let v: Value = serde_json::from_str(&fetch_text(&format!("{API}/{ns}/{name}"))?).map_err(|e| e.to_string())?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let readme = v
        .pointer("/files/readme")
        .and_then(Value::as_str)
        .and_then(|u| fetch_text(u).ok())
        .map(|md| readme_paragraphs(&md))
        .unwrap_or_default();
    Ok(Details {
        license: s("license"),
        repository: s("repository").trim_end_matches(".git").to_string(),
        homepage: s("homepage"),
        updated: s("timestamp").chars().take(10).collect(),
        reviews: v["reviewCount"].as_u64().unwrap_or(0),
        readme,
    })
}

/// The readme's first paragraphs as plain text: no pictures, badges, HTML, tables or code.
pub fn readme_paragraphs(md: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    let mut code = false;
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        let t = cur.trim();
        if t.len() > 1 {
            out.push(t.to_string());
        }
        cur.clear();
    };
    for line in md.lines() {
        let l = line.trim();
        if l.starts_with("```") {
            code = !code;
            flush(&mut cur, &mut out);
            continue;
        }
        if code || l.starts_with('<') || l.starts_with("![") || l.starts_with("[![") || l.starts_with('|') || l.starts_with("---") || l.starts_with("[//]") {
            flush(&mut cur, &mut out);
            continue;
        }
        if l.is_empty() || l.starts_with('#') {
            flush(&mut cur, &mut out);
            continue;
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(&plain(l));
    }
    flush(&mut cur, &mut out);
    // Real sentences only: short lines are headings, button rows and link lists.
    out.into_iter().filter(|p| p.len() >= 30).take(6).collect()
}

/// A markdown line without links' targets, emphasis or list markers.
fn plain(l: &str) -> String {
    let l = l.trim_start_matches(['-', '*', '+', '>']).trim_start();
    let mut out = String::new();
    let mut rest = l;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match (after.find("]("), after.find(']')) {
            (Some(j), Some(k)) if j == k => {
                out.push_str(&after[..j]);
                let tail = &after[j + 2..];
                rest = tail.find(')').map_or("", |e| &tail[e + 1..]);
            }
            _ => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    // Inline HTML (<a href>, <b>) keeps its text.
    let mut text = String::new();
    let mut tag = false;
    for c in out.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            _ if !tag => text.push(c),
            _ => {}
        }
    }
    text.replace("**", "").replace('`', "")
}

/// An installed theme extension: what it is, its palettes and its file-icon themes, each
/// with its label (an icon theme by the path of its mapping file).
pub struct Installed {
    pub item: Item,
    pub themes: Vec<(String, Palette)>,
    pub icons: Vec<(String, PathBuf)>,
}

/// Every theme installed from Open VSX.
pub fn installed() -> Vec<Installed> {
    let mut v: Vec<Installed> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| read_installed(&e.path()))
        .collect();
    v.sort_by(|a, b| a.item.name.to_lowercase().cmp(&b.item.name.to_lowercase()));
    v
}

fn read_installed(path: &Path) -> Option<Installed> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let id = s("id");
    let item = Item {
        icon: icon_path(&id).is_file().then(|| icon_path(&id)),
        name: s("name"),
        publisher: s("publisher"),
        about: s("about"),
        version: s("version"),
        downloads: v["downloads"].as_u64().unwrap_or(0),
        rating: v["rating"].as_f64(),
        verified: v["verified"].as_bool().unwrap_or(false),
        download: s("download"),
        theme: true,
        id,
    };
    let themes = v["themes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| Some((t["label"].as_str()?.to_string(), Palette::from_json(&t["palette"])?)))
        .collect();
    let base = dir().join(&item.id);
    let icons = v["icons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| Some((t["label"].as_str()?.to_string(), base.join(t["path"].as_str()?))))
        .collect();
    Some(Installed { item, themes, icons })
}

/// The palette chosen in settings: "namespace.name#label".
pub fn palette_for(choice: &str) -> Option<Palette> {
    let (id, label) = choice.split_once('#')?;
    let ins = read_installed(&dir().join(format!("{id}.json")))?;
    ins.themes.into_iter().find(|t| t.0 == label).map(|t| t.1)
}

/// Downloads `it`, turns every colour theme in it into a palette and keeps them.
/// Returns the first theme's label.
pub fn install(it: &Item) -> Result<String, String> {
    let tmp = std::env::temp_dir().join(format!("ki-vsx-{}-{}", it.id, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let vsix = tmp.join("theme.vsix");
    let r = (|| {
        fetch(&it.download, &vsix)?;
        unpack(&vsix, &tmp)?;
        let ext = tmp.join("extension");
        let pkg: Value = serde_json::from_str(&strip_jsonc(&std::fs::read_to_string(ext.join("package.json")).map_err(|e| e.to_string())?))
            .map_err(|e| format!("package.json: {e}"))?;
        let mut themes = vec![];
        let mut icons = vec![];
        for t in pkg.pointer("/contributes/iconThemes").and_then(Value::as_array).into_iter().flatten() {
            let (Some(label), Some(path)) = (t["label"].as_str().or(t["id"].as_str()), t["path"].as_str()) else { continue };
            icons.push(json!({ "label": label, "path": path.trim_start_matches("./") }));
        }
        for t in pkg.pointer("/contributes/themes").and_then(Value::as_array).into_iter().flatten() {
            let (Some(label), Some(path)) = (t["label"].as_str().or(t["id"].as_str()), t["path"].as_str()) else { continue };
            let light = match t["uiTheme"].as_str() {
                Some("vs" | "hc-light") => Some(true),
                Some(_) => Some(false),
                None => None,
            };
            if let Some(v) = load_theme(&ext.join(path), 0) {
                themes.push(json!({ "label": label, "palette": Palette::from_vscode(&v, light).to_json() }));
            }
        }
        if themes.is_empty() && icons.is_empty() {
            return Err("it has no colour or file-icon theme, and the rest of it needs VS Code's extension host, which KI does not have".to_string());
        }
        let first = themes.first().or(icons.first()).and_then(|t| t["label"].as_str()).unwrap_or("").to_string();
        let doc = json!({
            "id": it.id, "name": it.name, "publisher": it.publisher, "about": it.about, "version": it.version,
            "downloads": it.downloads, "rating": it.rating, "verified": it.verified, "download": it.download,
            "themes": themes, "icons": icons,
        });
        std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
        if !icons.is_empty() {
            // An icon theme's pictures stay where its mapping points.
            let keep = dir().join(&it.id);
            let _ = std::fs::remove_dir_all(&keep);
            std::fs::rename(&ext, &keep).map_err(|e| format!("could not keep its icons: {e}"))?;
        }
        std::fs::write(dir().join(format!("{}.json", it.id)), serde_json::to_string_pretty(&doc).unwrap()).map_err(|e| e.to_string())?;
        Ok(first)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

/// A theme file, with the theme it `include`s merged under it.
fn load_theme(path: &Path, depth: u32) -> Option<Value> {
    let mut v: Value = serde_json::from_str(&strip_jsonc(&std::fs::read_to_string(path).ok()?)).ok()?;
    if let (Some(inc), true) = (v["include"].as_str().map(String::from), depth < 4) {
        if let Some(mut base) = load_theme(&path.parent()?.join(inc), depth + 1) {
            if let (Some(b), Some(o)) = (base["colors"].as_object().cloned(), v["colors"].as_object()) {
                let mut m = b;
                m.extend(o.clone());
                base["colors"] = Value::Object(m);
            } else if v["colors"].is_object() {
                base["colors"] = v["colors"].clone();
            }
            let mut tc = base["tokenColors"].as_array().cloned().unwrap_or_default();
            tc.extend(v["tokenColors"].as_array().cloned().unwrap_or_default());
            base["tokenColors"] = Value::Array(tc);
            v = base;
        }
    }
    Some(v)
}

pub fn uninstall(id: &str) -> Result<(), String> {
    let _ = std::fs::remove_file(icon_path(id));
    let _ = std::fs::remove_dir_all(dir().join(id));
    std::fs::remove_file(dir().join(format!("{id}.json"))).map_err(|e| e.to_string())
}

// ---------- file-icon themes ----------

/// A VS Code file-icon theme, read: pictures by file name, extension, language and folder.
#[derive(Default)]
pub struct IconTheme {
    file: Option<PathBuf>,
    folder: Option<PathBuf>,
    folder_open: Option<PathBuf>,
    names: HashMap<String, PathBuf>,
    exts: HashMap<String, PathBuf>,
    langs: HashMap<String, PathBuf>,
    folders: HashMap<String, PathBuf>,
    folders_open: HashMap<String, PathBuf>,
}

static ICONS: RwLock<Option<IconTheme>> = RwLock::new(None);

impl IconTheme {
    /// Reads the mapping at `path`; dark themes use it as is (light variants are not read).
    pub fn load(path: &Path) -> Option<IconTheme> {
        let v: Value = serde_json::from_str(&strip_jsonc(&std::fs::read_to_string(path).ok()?)).ok()?;
        let base = path.parent()?;
        let defs = v["iconDefinitions"].as_object()?;
        let pic = |id: &Value| -> Option<PathBuf> {
            let p = defs.get(id.as_str()?)?["iconPath"].as_str()?;
            let f = base.join(p);
            f.is_file().then_some(f)
        };
        let map = |k: &str| -> HashMap<String, PathBuf> {
            v[k].as_object().into_iter().flatten().filter_map(|(n, id)| Some((n.to_lowercase(), pic(id)?))).collect()
        };
        Some(IconTheme {
            file: pic(&v["file"]),
            folder: pic(&v["folder"]),
            folder_open: pic(&v["folderExpanded"]).or_else(|| pic(&v["folder"])),
            names: map("fileNames"),
            exts: map("fileExtensions"),
            langs: map("languageIds"),
            folders: map("folderNames"),
            folders_open: map("folderNamesExpanded"),
        })
    }

    /// The picture for a file: its whole name, then its longest extension ("d.ts" before
    /// "ts"), then its language, then the theme's plain file.
    pub fn file(&self, name: &str) -> Option<PathBuf> {
        let lower = name.to_lowercase();
        if let Some(p) = self.names.get(&lower) {
            return Some(p.clone());
        }
        let mut rest = lower.as_str();
        while let Some(i) = rest.find('.') {
            rest = &rest[i + 1..];
            if let Some(p) = self.exts.get(rest) {
                return Some(p.clone());
            }
        }
        let lang = crate::servers::language_id(Path::new(&lower));
        self.langs.get(&lang).cloned().or_else(|| self.file.clone())
    }

    pub fn folder(&self, name: &str, open: bool) -> Option<PathBuf> {
        let lower = name.to_lowercase();
        if open {
            self.folders_open.get(&lower).or(self.folders.get(&lower)).or(self.folder_open.as_ref()).cloned()
        } else {
            self.folders.get(&lower).or(self.folder.as_ref()).cloned()
        }
    }
}

/// Puts the icon theme chosen in settings ("namespace.name#label") on; "" for KI's own.
pub fn set_icon_theme(choice: &str) {
    let theme = choice.split_once('#').and_then(|(id, label)| {
        let ins = read_installed(&dir().join(format!("{id}.json")))?;
        let path = ins.icons.into_iter().find(|t| t.0 == label)?.1;
        IconTheme::load(&path)
    });
    *ICONS.write().unwrap() = theme;
}

/// The icon theme's picture for a file, if one is on.
pub fn file_icon(name: &str) -> Option<PathBuf> {
    ICONS.read().unwrap().as_ref()?.file(name)
}

pub fn folder_icon(name: &str, open: bool) -> Option<PathBuf> {
    ICONS.read().unwrap().as_ref()?.folder(name, open)
}

/// 484347 as "484K".
pub fn count(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1000..=999_999 => format!("{}K", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_themes_map_names() {
        let d = std::env::temp_dir().join(format!("ki-icons-{}", std::process::id()));
        std::fs::create_dir_all(d.join("icons")).unwrap();
        for f in ["file", "rust", "ts", "dts", "cargo", "src", "src-open", "folder"] {
            std::fs::write(d.join("icons").join(format!("{f}.svg")), "<svg/>").unwrap();
        }
        let map = r#"{
            // comments are allowed
            "iconDefinitions": {
                "_file": {"iconPath": "./icons/file.svg"}, "_rust": {"iconPath": "./icons/rust.svg"},
                "_ts": {"iconPath": "./icons/ts.svg"}, "_dts": {"iconPath": "./icons/dts.svg"},
                "_cargo": {"iconPath": "./icons/cargo.svg"}, "_src": {"iconPath": "./icons/src.svg"},
                "_src_open": {"iconPath": "./icons/src-open.svg"}, "_folder": {"iconPath": "./icons/folder.svg"},
            },
            "file": "_file", "folder": "_folder",
            "fileExtensions": {"ts": "_ts", "d.ts": "_dts"}, "fileNames": {"cargo.toml": "_cargo"},
            "languageIds": {"rust": "_rust"}, "folderNames": {"src": "_src"}, "folderNamesExpanded": {"src": "_src_open"},
        }"#;
        std::fs::write(d.join("theme.json"), map).unwrap();
        let t = IconTheme::load(&d.join("theme.json")).unwrap();
        let name = |p: Option<PathBuf>| p.unwrap().file_stem().unwrap().to_string_lossy().into_owned();
        assert_eq!(name(t.file("Cargo.toml")), "cargo");
        assert_eq!(name(t.file("index.d.ts")), "dts");
        assert_eq!(name(t.file("a.ts")), "ts");
        assert_eq!(name(t.file("main.rs")), "rust");
        assert_eq!(name(t.file("notes.txt")), "file");
        assert_eq!(name(t.folder("src", true)), "src-open");
        assert_eq!(name(t.folder("docs", false)), "folder");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn readme_turns_plain() {
        let md = "# Dracula\n\n![shot](a.png)\n\n> A **dark** theme for [VS Code](https://x.y) and <a href=\"z\">more</a>.\n\n```js\ncode\n```\n<p>html</p>\n- one\n- two";
        assert_eq!(readme_paragraphs(md), vec!["A dark theme for VS Code and more."]);
        assert_eq!(count(484_347), "484K");
        assert_eq!(enc("one dark"), "one%20dark");
    }
}

#[cfg(test)]
mod net {
    /// Searches, installs and reads back real themes. Needs the network: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn installs_real_themes() {
        let tmp = std::env::temp_dir().join(format!("ki-vsx-test-{}", std::process::id()));
        // SAFETY: the only test touching the environment, run on its own.
        unsafe { std::env::set_var("APPDATA", &tmp) };
        for q in ["dracula", "one dark pro", "nord", "catppuccin"] {
            let hits = super::search(q).unwrap();
            let it = &hits[0];
            let label = super::install(it).unwrap_or_else(|e| panic!("{}: {e}", it.id));
            let p = super::palette_for(&format!("{}#{label}", it.id)).unwrap();
            println!("{q}: {} '{label}' icon={} {:?}", it.id, it.icon.is_some(), p.swatch());
        }
        let hits = super::search("material icon theme").unwrap();
        let it = hits.iter().find(|h| h.id == "PKief.material-icon-theme").expect("material icon theme found");
        let label = super::install(it).unwrap();
        super::set_icon_theme(&format!("{}#{label}", it.id));
        let rs = super::file_icon("main.rs").expect("an icon for .rs");
        println!("material '{label}': main.rs -> {}", rs.display());
        assert!(super::folder_icon("src", true).is_some());
        assert_eq!(super::installed().len(), 5);
        let d = super::details(&super::installed()[0].item.id).unwrap();
        println!("{:?}", d);
        std::fs::remove_dir_all(&tmp).ok();
    }
}

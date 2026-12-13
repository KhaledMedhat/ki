//! Colour themes from Open VSX (open-vsx.org), the open registry of VS Code extensions.
//! KI only takes a theme's colours: it downloads the .vsix, reads the theme files, turns each
//! into a KI palette and keeps that as JSON in `themes/`. No extension code runs.

use std::path::{Path, PathBuf};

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
        id,
    })
}

/// Theme extensions matching `q` (the most downloaded first; all of them for an empty `q`).
/// Fetches their icons too, so the list shows complete.
pub fn search(q: &str) -> Result<Vec<Item>, String> {
    let url = format!("{API}/-/search?query={}&category=Themes&size=30&sortBy=downloadCount&sortOrder=desc", enc(q.trim()));
    let v: Value = serde_json::from_str(&fetch_text(&url)?).map_err(|e| e.to_string())?;
    let found: Vec<(Item, Option<String>)> = v["extensions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| !e["deprecated"].as_bool().unwrap_or(false))
        // ponytail: the search can't ask for colour themes only; file-icon themes share the
        // category and nearly all say "icon" in their name. Check package.json if that fails.
        .filter(|e| !format!("{} {}", e["name"], e["displayName"]).to_lowercase().contains("icon"))
        .filter_map(|e| Some((item(e)?, e.pointer("/files/icon").and_then(Value::as_str).map(String::from))))
        .collect();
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

/// An installed theme extension: what it is and its palettes, each with its label.
pub struct Installed {
    pub item: Item,
    pub themes: Vec<(String, Palette)>,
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
        id,
    };
    let themes = v["themes"]
        .as_array()?
        .iter()
        .filter_map(|t| Some((t["label"].as_str()?.to_string(), Palette::from_json(&t["palette"])?)))
        .collect();
    Some(Installed { item, themes })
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
        if themes.is_empty() {
            return Err("it has no colour theme KI can read".to_string());
        }
        let first = themes[0]["label"].as_str().unwrap_or("").to_string();
        let doc = json!({
            "id": it.id, "name": it.name, "publisher": it.publisher, "about": it.about, "version": it.version,
            "downloads": it.downloads, "rating": it.rating, "verified": it.verified, "download": it.download, "themes": themes,
        });
        std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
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
    std::fs::remove_file(dir().join(format!("{id}.json"))).map_err(|e| e.to_string())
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
        for q in ["dracula", "one dark pro", "github theme", "catppuccin"] {
            let hits = super::search(q).unwrap();
            let it = &hits[0];
            let label = super::install(it).unwrap_or_else(|e| panic!("{}: {e}", it.id));
            let p = super::palette_for(&format!("{}#{label}", it.id)).unwrap();
            println!("{q}: {} '{label}' icon={} {:?}", it.id, it.icon.is_some(), p.swatch());
        }
        assert_eq!(super::installed().len(), 4);
        let d = super::details(&super::installed()[0].item.id).unwrap();
        println!("{:?}", d);
        std::fs::remove_dir_all(&tmp).ok();
    }
}

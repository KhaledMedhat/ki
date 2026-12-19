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
    /// Whether it can work in KI, from its package.json.
    pub fit: Fit,
}

/// How much of an extension works in KI.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Fit {
    #[default]
    Works,
    /// Some of it works; the text says what does not.
    Partly(String),
    /// Nothing of it can work; the text says why. Hidden from search.
    No(String),
}

/// What KI takes from an extension today (its code runs in the extension host besides).
/// Grows as KI answers more of what the host asks of the window.
const SUPPORTED: &[&str] = &[
    "themes", "iconThemes", "commands", "configuration", "keybindings", "menus", "submenus", "views",
    "viewsContainers", "customEditors", "snippets", "grammars", "languages",
];

/// Licensed by Microsoft for VS Code alone, so never usable elsewhere.
const VS_CODE_ONLY: &[&str] = &[
    "ms-python.vscode-pylance", "ms-dotnettools.csdevkit", "ms-dotnettools.vscodeintellicode-csharp",
    "ms-vscode-remote.", "ms-vscode.remote-", "github.copilot", "ms-vsliveshare.", "visualstudioexptteam.",
];

fn vs_code_only(id: &str) -> bool {
    let id = id.to_lowercase();
    VS_CODE_ONLY.iter().any(|p| if p.ends_with('.') || p.ends_with('-') { id.starts_with(p) } else { id == *p || id.starts_with(&format!("{p}-")) })
}

/// Judges an extension by its package.json: what it adds against what KI can use.
pub fn fit(id: &str, m: &Value) -> Fit {
    if vs_code_only(id) {
        return Fit::No("Microsoft licenses it for VS Code only".into());
    }
    if m["enabledApiProposals"].as_array().is_some_and(|a| !a.is_empty()) {
        return Fit::No("It uses VS Code's preview APIs, which only VS Code itself may use".into());
    }
    if let Some(d) = m["extensionDependencies"].as_array().into_iter().flatten().filter_map(Value::as_str).find(|d| vs_code_only(d)) {
        return Fit::No(format!("It needs {d}, which Microsoft licenses for VS Code only"));
    }
    let keys: Vec<&str> = m["contributes"].as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
    let (mut good, mut bad): (Vec<&str>, Vec<&str>) = keys.into_iter().partition(|k| SUPPORTED.contains(k));
    if m["main"].is_string() {
        good.push("code");
    } else if m["browser"].is_string() {
        bad.insert(0, "web code");
    }
    let bad: Vec<&str> = bad.into_iter().map(|k| match k {
        "web code" => "its code (made for the browser only)",
        "grammars" => "syntax colours",
        "languages" => "language settings",
        "snippets" => "snippets",
        "configuration" => "settings",
        "notebooks" | "notebookRenderer" => "notebooks",
        "debuggers" | "breakpoints" => "debugging",
        k => k,
    }).fold(vec![], |mut v, k| { if !v.contains(&k) { v.push(k); } v });
    match (good.is_empty(), bad.is_empty()) {
        (_, true) if !good.is_empty() => Fit::Works,
        (true, true) => Fit::No("It adds nothing KI can use".into()),
        (true, false) => Fit::No(format!("KI can't run {} yet", bad.join(", "))),
        (false, false) => Fit::Partly(format!("KI doesn't show its {} yet", bad.join(", "))),
        _ => unreachable!(),
    }
}

/// An extension's package.json, kept on disk by version (they never change).
fn manifest(it: &Item) -> Option<Value> {
    let path = dir().join("manifests").join(format!("{}@{}.json", it.id, it.version));
    if !path.is_file() {
        let (ns, name) = it.id.split_once('.')?;
        std::fs::create_dir_all(path.parent()?).ok()?;
        fetch(&format!("{API}/{ns}/{name}/{}/file/package.json", it.version), &path).ok()?;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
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
    /// The whole readme as a page (pictures, animations and videos too), for a web view.
    pub readme_html: String,
}

/// A readme as a page: GitHub-flavoured markdown (tables, task lists, its own HTML), relative
/// paths taken from `base`, and videos shown as players: `.mp4` / `.webm` / `.mov` pictures
/// and GitHub attachment links on a line of their own, as GitHub shows them.
pub fn readme_html(md: &str, base: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, html};
    let attr = |u: &str| u.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
    let video = |u: &str| {
        let l = u.to_lowercase();
        let path = l.split(['?', '#']).next().unwrap_or("");
        l.contains("github.com/user-attachments/assets/") || [".mp4", ".webm", ".mov"].iter().any(|e| path.ends_with(e))
    };
    let player = |u: &str| format!("<video src=\"{}\" controls muted playsinline></video>", attr(u));
    let md: String = md
        .lines()
        .map(|l| {
            let t = l.trim();
            if t.starts_with("https://") && !t.contains(char::is_whitespace) && video(t) { player(t) } else { l.to_string() }
        })
        .collect::<Vec<_>>()
        .join("
");
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_HEADING_ATTRIBUTES;
    let mut skip = false;
    let events = Parser::new_ext(&md, opts).filter_map(|e| match e {
        Event::Start(Tag::Image { dest_url, .. }) if video(&dest_url) => {
            skip = true;
            Some(Event::Html(player(&dest_url).into()))
        }
        Event::End(TagEnd::Image) if skip => {
            skip = false;
            None
        }
        _ if skip => None,
        e => Some(e),
    });
    let mut body = String::new();
    html::push_html(&mut body, events);
    format!(
        r##"<!DOCTYPE html><html><head><meta charset="utf-8"><base href="{}"><style>
main {{ padding: 20px 8px 48px; max-width: 920px; line-height: 1.6; font-size: 14px; }}
img, video {{ max-width: 100%; height: auto; }}
video {{ display: block; margin: 12px 0; border-radius: 6px; }}
h1, h2 {{ padding-bottom: .3em; border-bottom: 1px solid var(--vscode-widget-border, rgba(128, 128, 128, .25)); }}
h1 {{ font-size: 1.8em; }} h2 {{ font-size: 1.4em; margin-top: 1.6em; }}
pre {{ padding: 12px 14px; border-radius: 6px; overflow: auto; background: var(--vscode-textCodeBlock-background, rgba(128, 128, 128, .12)); }}
pre code {{ background: none; padding: 0; }}
table {{ border-collapse: collapse; margin: 12px 0; display: block; overflow: auto; }}
th, td {{ border: 1px solid rgba(128, 128, 128, .3); padding: 6px 12px; }}
blockquote {{ margin: 0; padding: 0 1em; border-left: 3px solid var(--vscode-textBlockQuote-border, rgba(128, 128, 128, .4)); }}
hr {{ border: 0; border-top: 1px solid rgba(128, 128, 128, .3); }}
</style></head><body><main>{body}</main><script>
// Links within the readme jump; the rest open in the browser (KI's web view sends them there).
document.addEventListener('click', (e) => {{
  const a = e.target.closest('a[href^="#"]');
  if (!a) return;
  e.preventDefault();
  const id = decodeURIComponent(a.getAttribute('href').slice(1));
  const t = document.getElementById(id) || document.getElementsByName(id)[0]
    || [...document.querySelectorAll('h1,h2,h3,h4,h5,h6')].find((h) => h.textContent.trim().toLowerCase().replace(/[^\w\- ]/g, '').replace(/ /g, '-') === id.toLowerCase());
  if (t) t.scrollIntoView();
}});
</script></body></html>"##,
        attr(base)
    )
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
        fit: Fit::Works,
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
    // Each one's package.json says whether it can work here.
    let fits: Vec<_> = found
        .iter()
        .map(|(it, _)| {
            let it = it.clone();
            std::thread::spawn(move || manifest(&it).map(|m| fit(&it.id, &m)))
        })
        .collect();
    let fits: Vec<Option<Fit>> = fits.into_iter().map(|h| h.join().ok().flatten()).collect();
    Ok(found
        .into_iter()
        .zip(fits)
        .map(|((mut it, _), f)| {
            it.icon = icon_path(&it.id).is_file().then(|| icon_path(&it.id));
            // No package.json: judge by the theme search alone.
            it.fit = f.unwrap_or(if it.theme { Fit::Works } else { Fit::No("Its package.json could not be read".into()) });
            it.theme = !matches!(it.fit, Fit::No(_));
            it
        })
        .collect())
}

/// License, links, last update and the start of the readme.
pub fn details(id: &str) -> Result<Details, String> {
    let (ns, name) = id.split_once('.').ok_or("bad id")?;
    let v: Value = serde_json::from_str(&fetch_text(&format!("{API}/{ns}/{name}"))?).map_err(|e| e.to_string())?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let url = v.pointer("/files/readme").and_then(Value::as_str).unwrap_or("");
    let md = if url.is_empty() { String::new() } else { fetch_text(url).unwrap_or_default() };
    // Its pictures' relative paths are files of the same version.
    let base = url.rsplit_once('/').map(|(b, _)| format!("{b}/")).unwrap_or_default();
    Ok(Details {
        license: s("license"),
        repository: s("repository").trim_end_matches(".git").to_string(),
        homepage: s("homepage"),
        updated: s("timestamp").chars().take(10).collect(),
        reviews: v["reviewCount"].as_u64().unwrap_or(0),
        readme: readme_paragraphs(&md),
        readme_html: if md.trim().is_empty() { String::new() } else { readme_html(&md, &base) },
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
    /// It has code, run by the extension host; its files stay in `themes/<id>/`.
    pub code: bool,
}

/// Installed extensions with code, for the extension host.
pub fn code_extensions() -> Vec<crate::exthost::Ext> {
    installed()
        .into_iter()
        .filter(|x| x.code)
        .filter_map(|x| {
            let dir = dir().join(&x.item.id);
            let manifest = serde_json::from_str(&strip_jsonc(&std::fs::read_to_string(dir.join("package.json")).ok()?)).ok()?;
            Some(crate::exthost::Ext { dir, manifest })
        })
        .collect()
}

/// TextMate grammars of installed extensions: (file extensions without the dot, grammar file).
pub fn grammar_files() -> Vec<(Vec<String>, PathBuf)> {
    let mut out = vec![];
    for x in installed() {
        let d = dir().join(&x.item.id);
        let Some(pkg) = std::fs::read_to_string(d.join("package.json")).ok().and_then(|t| serde_json::from_str::<Value>(&strip_jsonc(&t)).ok()) else {
            continue;
        };
        let c = &pkg["contributes"];
        for g in c["grammars"].as_array().into_iter().flatten() {
            let (Some(lang), Some(path)) = (g["language"].as_str(), g["path"].as_str()) else { continue };
            let exts: Vec<String> = c["languages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|l| l["id"] == lang)
                .flat_map(|l| l["extensions"].as_array().cloned().unwrap_or_default())
                .filter_map(|e| Some(e.as_str()?.trim_start_matches('.').to_ascii_lowercase()))
                .collect();
            if !exts.is_empty() {
                out.push((exts, d.join(path.trim_start_matches("./"))));
            }
        }
    }
    out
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
        fit: Fit::Works,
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
    Some(Installed { item, themes, icons, code: v["code"].as_bool().unwrap_or(false) })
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
        let code = pkg["main"].is_string();
        let snippets: Vec<Value> = pkg.pointer("/contributes/snippets").and_then(Value::as_array).into_iter().flatten()
            .filter(|s| s["language"].is_string() && s["path"].is_string()).cloned().collect();
        let grammars = pkg.pointer("/contributes/grammars").and_then(Value::as_array).is_some_and(|g| g.iter().any(|g| g["language"].is_string()));
        if themes.is_empty() && icons.is_empty() && !code && snippets.is_empty() && !grammars {
            return Err("it has nothing KI can use yet".to_string());
        }
        let first = themes.first().or(icons.first()).and_then(|t| t["label"].as_str()).unwrap_or("").to_string();
        let doc = json!({
            "id": it.id, "name": it.name, "publisher": it.publisher, "about": it.about, "version": it.version,
            "downloads": it.downloads, "rating": it.rating, "verified": it.verified, "download": it.download,
            "themes": themes, "icons": icons, "code": code, "snippets": snippets,
        });
        std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
        if !icons.is_empty() || code || !snippets.is_empty() || grammars {
            // An icon theme's pictures stay where its mapping points; code runs from there.
            let keep = dir().join(&it.id);
            let _ = std::fs::remove_dir_all(&keep);
            std::fs::rename(&ext, &keep).map_err(|e| format!("could not keep its icons: {e}"))?;
        }
        std::fs::write(dir().join(format!("{}.json", it.id)), serde_json::to_string_pretty(&doc).unwrap()).map_err(|e| e.to_string())?;
        crate::tm::reset();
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
    crate::tm::reset();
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
    fn judges_what_works() {
        let j = |id: &str, m: &str| fit(id, &serde_json::from_str(m).unwrap());
        assert_eq!(j("a.theme", r#"{"contributes":{"themes":[]}}"#), Fit::Works);
        assert_eq!(j("a.icons", r#"{"contributes":{"iconThemes":[],"themes":[]}}"#), Fit::Works);
        assert_eq!(j("a.t", r#"{"main":"x.js","contributes":{"themes":[],"commands":[]}}"#), Fit::Works);
        assert!(matches!(j("eamodio.gitlens", r#"{"main":"x.js","contributes":{"commands":[],"views":[],"menus":[],"notebooks":[],"snippets":[]}}"#), Fit::Partly(s) if s.contains("notebooks") && !s.contains("snippets")));
        assert!(matches!(j("a.web", r#"{"browser":"x.js"}"#), Fit::No(s) if s.contains("browser only")));
        assert!(matches!(j("a.b", r#"{"enabledApiProposals":["x"],"contributes":{"themes":[]}}"#), Fit::No(s) if s.contains("preview")));
        assert!(matches!(j("a.b", r#"{"extensionDependencies":["ms-vscode-remote.remote-ssh"]}"#), Fit::No(s) if s.contains("remote-ssh")));
        assert!(matches!(j("GitHub.copilot-chat", "{}"), Fit::No(_)));
        assert_eq!(j("a.snips", r#"{"contributes":{"snippets":[]}}"#), Fit::Works);
        assert!(!vs_code_only("github.vscode-pull-request-github"));
    }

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
    fn readme_page_shows_pictures_and_videos() {
        let h = readme_html("# Hi

![shot](images/a.png)

![demo](media/demo.mp4)

https://github.com/user-attachments/assets/1234

|a|b|
|-|-|
|1|2|", "https://x/file/");
        assert!(h.contains(r#"<base href="https://x/file/">"#));
        assert!(h.contains(r#"<img src="images/a.png" alt="shot""#));
        assert!(h.contains(r#"<video src="media/demo.mp4" controls"#));
        assert!(h.contains(r#"<video src="https://github.com/user-attachments/assets/1234" controls"#));
        assert!(h.contains("<table>"));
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

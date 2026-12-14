//! The browser tab: the system web view (WebView2 on Windows, WKWebView on macOS) as a
//! child window laid over the tab's body, for localhost and dev pages. Linux has none
//! here (wry needs GTK there), so its tab offers the system browser instead.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// What the page reports back, read on the next tick.
#[derive(Default)]
pub struct State {
    pub title: String,
    pub url: String,
    pub loading: bool,
    /// A link that asked for a new window: KI opens it in a new tab.
    pub new_tab: Option<String>,
    pub changed: bool,
}

pub struct Page {
    pub state: Rc<RefCell<State>>,
    /// What an extension's page posted (`acquireVsCodeApi().postMessage`), as JSON.
    pub inbox: Rc<RefCell<Vec<String>>>,
    /// Wanted on screen, and on screen (it shows once it has a box).
    want: Cell<bool>,
    shown: Cell<bool>,
    at: Cell<[f32; 4]>,
    #[cfg(any(windows, target_os = "macos"))]
    view: wry::WebView,
    #[cfg(any(windows, target_os = "macos"))]
    _ctx: wry::WebContext,
}

/// What was typed into the address bar, as an address: `3000` and `:3000` are localhost
/// ports, `localhost:5173` and `127.0.0.1` get http, a word with a dot gets https, and
/// anything else is searched for.
pub fn address(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() || s.contains("://") || s.starts_with("about:") {
        return s.to_string();
    }
    let port = s.strip_prefix(':').unwrap_or(s);
    if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
        return format!("http://localhost:{port}");
    }
    let host = s.split(['/', ':']).next().unwrap_or("");
    if host == "localhost" || host.parse::<std::net::Ipv4Addr>().is_ok() || host.ends_with(".local") {
        return format!("http://{s}");
    }
    if s.contains('.') && !s.contains(' ') {
        return format!("https://{s}");
    }
    let q: String = s
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("https://duckduckgo.com/?q={q}")
}

#[test]
fn reads_addresses() {
    assert_eq!(address("3000"), "http://localhost:3000");
    assert_eq!(address(":5173"), "http://localhost:5173");
    assert_eq!(address("localhost:8080/api"), "http://localhost:8080/api");
    assert_eq!(address("127.0.0.1:4000"), "http://127.0.0.1:4000");
    assert_eq!(address("excalidraw.com"), "https://excalidraw.com");
    assert_eq!(address("https://x.dev/a"), "https://x.dev/a");
    assert_eq!(address("rust lifetimes"), "https://duckduckgo.com/?q=rust+lifetimes");
}

/// Local dev servers answering on the usual ports (asked briefly, so the start page
/// can offer them).
pub fn dev_servers() -> Vec<u16> {
    const PORTS: &[u16] = &[3000, 3001, 4200, 4321, 5000, 5173, 5174, 8000, 8080, 8888];
    let addr = |p: u16| std::net::SocketAddr::from(([127, 0, 0, 1], p));
    PORTS
        .iter()
        .copied()
        .filter(|&p| std::net::TcpStream::connect_timeout(&addr(p), std::time::Duration::from_millis(40)).is_ok())
        .collect()
}

/// The KI window, as the web view's parent. Taken during a frame and used after it:
/// making a web view runs the message loop, which must not happen inside a GPUI update.
#[cfg(any(windows, target_os = "macos"))]
#[derive(Clone, Copy)]
pub struct Handle(wry::raw_window_handle::RawWindowHandle);

#[cfg(any(windows, target_os = "macos"))]
pub fn handle(w: &gpui::Window) -> Option<Handle> {
    use wry::raw_window_handle::HasWindowHandle;
    HasWindowHandle::window_handle(w).ok().map(|h| Handle(h.as_raw()))
}

#[cfg(any(windows, target_os = "macos"))]
impl wry::raw_window_handle::HasWindowHandle for Handle {
    fn window_handle(&self) -> Result<wry::raw_window_handle::WindowHandle<'_>, wry::raw_window_handle::HandleError> {
        // SAFETY: the KI window outlives its pages (they are dropped with its tabs).
        Ok(unsafe { wry::raw_window_handle::WindowHandle::borrow_raw(self.0) })
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
#[derive(Clone, Copy)]
pub struct Handle;

#[cfg(not(any(windows, target_os = "macos")))]
pub fn handle(_: &gpui::Window) -> Option<Handle> {
    Some(Handle)
}

#[cfg(any(windows, target_os = "macos"))]
impl Page {
    pub fn new(window: &Handle, url: &str) -> Result<Page, String> {
        let state = Rc::new(RefCell::new(State { url: url.into(), loading: true, ..State::default() }));
        let (s1, s2, s3) = (state.clone(), state.clone(), state.clone());
        let mut ctx = wry::WebContext::new(Some(crate::settings::config_dir().join("browser")));
        let view = wry::WebViewBuilder::new_with_web_context(&mut ctx)
            .with_url(url)
            .with_visible(false)
            .with_focused(false)
            .with_document_title_changed_handler(move |t| {
                let mut s = s1.borrow_mut();
                s.title = t;
                s.changed = true;
            })
            .with_on_page_load_handler(move |e, u| {
                let mut s = s2.borrow_mut();
                s.loading = matches!(e, wry::PageLoadEvent::Started);
                s.url = u;
                s.changed = true;
            })
            .with_new_window_req_handler(move |u, _| {
                let mut s = s3.borrow_mut();
                s.new_tab = Some(u);
                s.changed = true;
                wry::NewWindowResponse::Deny
            })
            .build_as_child(window)
            .map_err(|e| format!("No web view: {e}"))?;
        Ok(Page { state, inbox: Rc::default(), want: Cell::new(false), shown: Cell::new(false), at: Cell::new([0.; 4]), view, _ctx: ctx })
    }

    /// An extension's webview: its HTML and files served from `EXT_BASE`, with VS Code's
    /// `acquireVsCodeApi` and theme variables put in before the page's own scripts run.
    pub fn new_ext(window: &Handle, web: Arc<ExtWeb>) -> Result<Page, String> {
        let state = Rc::new(RefCell::new(State { loading: true, ..State::default() }));
        let inbox: Rc<RefCell<Vec<String>>> = Rc::default();
        let (s1, ib, w) = (state.clone(), inbox.clone(), web.clone());
        let init = EXT_INIT
            .replace("__LOOK__", &web.look.lock().map(|l| l.clone()).unwrap_or_default())
            .replace("__STATE__", &web.state.lock().map(|s| s.clone()).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "null".into()));
        let mut ctx = wry::WebContext::new(Some(crate::settings::config_dir().join("webviews")));
        let view = wry::WebViewBuilder::new_with_web_context(&mut ctx)
            .with_custom_protocol("kiwv".into(), move |_, req| serve(&w, req.uri().path()))
            .with_ipc_handler(move |r| ib.borrow_mut().push(r.into_body()))
            .with_on_page_load_handler(move |e, _| {
                s1.borrow_mut().loading = matches!(e, wry::PageLoadEvent::Started);
            })
            .with_initialization_script(init)
            // The page stays; links to the web open in the browser, as VS Code does.
            .with_navigation_handler(|u| {
                let own = u.starts_with(EXT_BASE) || u.starts_with("about:") || u.starts_with("data:");
                if !own {
                    open_external(&u);
                }
                own
            })
            .with_new_window_req_handler(|u, _| {
                open_external(&u);
                wry::NewWindowResponse::Deny
            })
            .with_url(format!("{EXT_BASE}/index.html"))
            .with_visible(false)
            .with_focused(false)
            .build_as_child(window)
            .map_err(|e| format!("No web view: {e}"))?;
        Ok(Page { state, inbox, want: Cell::new(false), shown: Cell::new(false), at: Cell::new([0.; 4]), view, _ctx: ctx })
    }

    /// Loads the extension's page again (its HTML changed).
    pub fn reload(&self) {
        self.state.borrow_mut().loading = true;
        let _ = self.view.load_url(&format!("{EXT_BASE}/index.html"));
    }

    /// Lays the page over `b` (window coordinates, logical pixels).
    pub fn place(&self, b: gpui::Bounds<gpui::Pixels>) {
        let at = [f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)];
        if self.at.replace(at) != at {
            let _ = self.view.set_bounds(wry::Rect {
                position: wry::dpi::LogicalPosition::new(at[0], at[1]).into(),
                size: wry::dpi::LogicalSize::new(at[2].max(1.), at[3].max(1.)).into(),
            });
        }
        self.apply();
    }

    /// Shows or hides it (it draws over everything in its box, so menus hide it).
    pub fn show(&self, on: bool) {
        self.want.set(on);
        self.apply();
    }

    fn apply(&self) {
        let on = self.want.get() && self.at.get()[2] > 0.;
        if self.shown.replace(on) != on {
            let _ = self.view.set_visible(on);
            if !on {
                let _ = self.view.focus_parent();
            }
        }
    }

    /// Gives the keyboard back to KI (a click outside the page).
    pub fn unfocus(&self) {
        let _ = self.view.focus_parent();
    }

    pub fn go(&self, url: &str) {
        let _ = self.view.load_url(url);
    }

    pub fn run(&self, js: &str) {
        let _ = self.view.evaluate_script(js);
    }

    pub fn devtools(&self) {
        self.view.open_devtools();
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
impl Page {
    pub fn new(_: &Handle, _: &str) -> Result<Page, String> {
        Err("This system has no built-in web view; open the page in your browser".into())
    }
    pub fn place(&self, _: gpui::Bounds<gpui::Pixels>) {}
    pub fn show(&self, _: bool) {}
    pub fn unfocus(&self) {}
    pub fn go(&self, _: &str) {}
    pub fn run(&self, _: &str) {}
    pub fn devtools(&self) {}
    pub fn new_ext(_: &Handle, _: Arc<ExtWeb>) -> Result<Page, String> {
        Err("This system has no built-in web view".into())
    }
    pub fn reload(&self) {}
}

/// Opens a web or mail link in the system's browser (nothing else: a page can't run programs).
#[cfg(any(windows, target_os = "macos"))]
fn open_external(u: &str) {
    if !(u.starts_with("https://") || u.starts_with("http://") || u.starts_with("mailto:")) {
        return;
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", u]).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(u).spawn();
}

/// Where extension pages are served from (wry's custom protocol `kiwv`).
pub const EXT_BASE: &str = if cfg!(windows) { "http://kiwv.localhost" } else { "kiwv://localhost" };

/// An extension's webview as its page's server sees it.
#[derive(Default)]
pub struct ExtWeb {
    pub html: Mutex<String>,
    /// Folders its page may load files from (`localResourceRoots`).
    pub roots: Mutex<Vec<PathBuf>>,
    /// `[[css variable, value]…, body class, background]` as JSON, from KI's theme.
    pub look: Mutex<String>,
    /// What the page saved last time (`setState`), as JSON, for `getState` until it saves again.
    pub state: Mutex<String>,
}

/// The extension's links to its files (`asWebviewUri`) as links to `EXT_BASE`.
pub fn ext_links(s: &str) -> String {
    let to = format!("{EXT_BASE}/res");
    // The "+" comes encoded too, as the extension's URI printed it.
    ["https://file+.", "https://file%2B.", "https://file%2b."]
        .iter()
        .fold(s.to_string(), |s, from| s.replace(&format!("{from}vscode-resource.vscode-cdn.net"), &to))
}

/// What an extension page asks for: its HTML, or a file under one of its roots.
#[cfg(any(windows, target_os = "macos"))]
fn serve(web: &ExtWeb, path: &str) -> wry::http::Response<std::borrow::Cow<'static, [u8]>> {
    let reply = |status: u16, mime: &str, body: Vec<u8>| {
        wry::http::Response::builder()
            .status(status)
            .header("Content-Type", mime)
            .header("Access-Control-Allow-Origin", "*")
            .body(std::borrow::Cow::Owned(body))
            .unwrap()
    };
    if path == "/index.html" {
        return reply(200, "text/html; charset=utf-8", web.html.lock().map(|h| h.clone()).unwrap_or_default().into_bytes());
    }
    let Some(rel) = path.strip_prefix("/res/") else {
        return reply(404, "text/plain", vec![]);
    };
    let file = decode(rel);
    let file = PathBuf::from(if cfg!(windows) { file } else { format!("/{file}") });
    let norm = |p: &std::path::Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    let inside = !file.components().any(|c| matches!(c, std::path::Component::ParentDir))
        && web.roots.lock().is_ok_and(|r| r.iter().any(|r| norm(&file).starts_with(&norm(r))));
    match inside.then(|| std::fs::read(&file).ok()).flatten() {
        Some(b) => reply(200, mime(&file), b),
        None => reply(404, "text/plain", vec![]),
    }
}

/// "%3A" and the like as the characters they stand for.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn mime(p: &std::path::Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase().as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" | "cjs" => "text/javascript",
        "css" => "text/css",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn serves_extension_files() {
    assert_eq!(decode("c%3A/Users/a%20b/x.js"), "c:/Users/a b/x.js");
    assert_eq!(ext_links("https://file%2B.vscode-resource.vscode-cdn.net/x"), format!("{EXT_BASE}/res/x"));
    assert_eq!(ext_links("src=\"https://file+.vscode-resource.vscode-cdn.net/c%3A/x.js\""), format!("src=\"{EXT_BASE}/res/c%3A/x.js\""));
    let dir = std::env::temp_dir().join("ki-web-test");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.css"), "body{}").unwrap();
    let web = ExtWeb { roots: Mutex::new(vec![dir.clone()]), ..ExtWeb::default() };
    let url = |p: &std::path::Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        format!("/res/{}", s.trim_start_matches('/'))
    };
    assert_eq!(serve(&web, &url(&dir.join("a.css"))).status(), 200);
    assert_eq!(serve(&web, &url(&dir.join("..").join("x.css"))).status(), 404);
    assert_eq!(serve(&web, &url(&std::env::temp_dir().join("other.css"))).status(), 404);
}

/// Put in every extension page before its scripts: VS Code's webview API (messages go out
/// through wry's IPC and come in as `message` events; state lives in sessionStorage), and
/// the theme as VS Code's CSS variables, body class and default styles.
const EXT_INIT: &str = r#"(() => {
  const ipc = (o) => window.ipc.postMessage(JSON.stringify(o));
  const key = 'ki-webview-state';
  const saved = __STATE__;
  const api = Object.freeze({
    postMessage: (m) => ipc({ t: 'msg', m }),
    getState: () => {
      try {
        const s = sessionStorage.getItem(key);
        return s === null ? (saved ?? undefined) : JSON.parse(s) ?? undefined;
      } catch { return undefined; }
    },
    setState: (s) => {
      try { sessionStorage.setItem(key, JSON.stringify(s)); } catch {}
      ipc({ t: 'state', s });
      return s;
    },
  });
  let taken = false;
  window.acquireVsCodeApi = () => {
    if (taken) throw new Error('An instance of the VS Code API has already been acquired');
    taken = true;
    return api;
  };
  // Save, undo and redo go to KI (a text field keeps its own undo), as VS Code forwards them.
  window.addEventListener('keydown', (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
    const k = e.key.toLowerCase(), t = e.target;
    const field = t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName));
    const what = k === 's' ? 'save' : field ? null : k === 'z' ? (e.shiftKey ? 'redo' : 'undo') : k === 'y' ? 'redo' : null;
    if (!what) return;
    e.preventDefault();
    ipc({ t: 'key', k: what });
  }, true);
  window.__kiPost = (data) => window.dispatchEvent(new MessageEvent('message', { data }));
  let [vars, kind, bg] = __LOOK__;
  const sheet = new CSSStyleSheet();
  const css = () => `html { background: ${bg}; scrollbar-color: var(--vscode-scrollbarSlider-background) transparent; }
body { background-color: transparent; color: var(--vscode-foreground); font-family: var(--vscode-font-family); font-weight: var(--vscode-font-weight); font-size: var(--vscode-font-size); margin: 0; padding: 0 20px; }
img, video { max-width: 100%; max-height: 100%; }
a, a code { color: var(--vscode-textLink-foreground); }
a:hover { color: var(--vscode-textLink-activeForeground); }
a:focus, input:focus, select:focus, textarea:focus { outline: 1px solid -webkit-focus-ring-color; outline-offset: -1px; }
code { font-family: var(--monaco-monospace-font); color: var(--vscode-textPreformat-foreground); background-color: var(--vscode-textPreformat-background); padding: 1px 3px; border-radius: 4px; }
pre code { padding: 0; }
blockquote { background: var(--vscode-textBlockQuote-background); border-color: var(--vscode-textBlockQuote-border); }`;
  const paint = () => {
    const h = document.documentElement;
    if (!h) return;
    for (const [k, v] of vars) h.style.setProperty(k, v);
    try {
      sheet.replaceSync(css());
      if (!document.adoptedStyleSheets.includes(sheet)) document.adoptedStyleSheets = [sheet, ...document.adoptedStyleSheets];
    } catch {}
  };
  const body = () => {
    document.body.classList.remove('vscode-dark', 'vscode-light');
    document.body.classList.add(kind);
    document.body.dataset.vscodeThemeKind = kind;
  };
  // KI's theme changed.
  window.__kiLook = (l) => {
    [vars, kind, bg] = l;
    paint();
    if (document.body) body();
  };
  // The page's own scripts read the colours at once, so they go on as soon as <html> and
  // <body> exist (the parser runs microtasks before each inline script).
  let painted = false, bodied = false;
  const watch = () => {
    if (!painted && document.documentElement) { painted = true; paint(); }
    if (!bodied && document.body) { bodied = true; body(); }
    return painted && bodied;
  };
  if (!watch()) {
    const mo = new MutationObserver(() => { if (watch()) mo.disconnect(); });
    mo.observe(document, { childList: true, subtree: true });
  }
})();"#;

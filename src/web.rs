//! The browser tab: the system web view (WebView2 on Windows, WKWebView on macOS) as a
//! child window laid over the tab's body, for localhost and dev pages. Linux has none
//! here (wry needs GTK there), so its tab offers the system browser instead.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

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
        Ok(Page { state, want: Cell::new(false), shown: Cell::new(false), at: Cell::new([0.; 4]), view, _ctx: ctx })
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
}

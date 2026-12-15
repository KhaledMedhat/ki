//! The built-in terminal: a shell on a pseudo-terminal (ConPTY on Windows), its
//! screen kept by alacritty's emulator, and the output cut into Warp-style blocks.
//!
//! Blocks come from prompt marks the shell prints (OSC 133, as Warp, VS Code and
//! iTerm use): `A;<folder>` where a prompt starts and `D;<exit code>` where a
//! command ends. KI installs a PowerShell prompt that prints them.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// PowerShell prompt that prints the block marks and nothing visible. The marks are
/// written aside, not returned: PSReadLine would count them as prompt width.
const PS_INIT: &str = "function global:prompt { $ok = $?; \
$c = if ($ok) { 0 } elseif ($global:LASTEXITCODE) { $global:LASTEXITCODE } else { 1 }; \
$e = [char]27; $b = [char]7; \
[Console]::Write(\"$e]133;D;$c$b$e]133;A;$($PWD.ProviderPath)$b\"); \"$e[0m\" }; \
try { Set-PSReadLineOption -PredictionSource None } catch {}";

/// Command Prompt has no exit code in its prompt, so blocks there show none.
const CMD_PROMPT: &str = r"$E]133;D;$E\$E]133;A;$P$E\$E[m";

/// bash (Git Bash, WSL): an empty prompt and the marks, run before every prompt.
const BASH_PROMPT: &str = r#"__c=$?; PS1=''; printf '\033]133;D;%s\007\033]133;A;%s\007' "$__c" "$(cygpath -w "$PWD" 2>/dev/null || pwd)""#;

/// The shells a terminal tab can run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Pwsh,
    PowerShell,
    Cmd,
    GitBash,
    Wsl,
}

#[cfg(windows)]
pub const KINDS: &[(Kind, &str)] = &[
    (Kind::Pwsh, "PowerShell 7"),
    (Kind::PowerShell, "Windows PowerShell"),
    (Kind::Cmd, "Command Prompt"),
    (Kind::GitBash, "Git Bash"),
    (Kind::Wsl, "WSL"),
];

/// Outside Windows the bash kind is the system's own bash.
#[cfg(not(windows))]
pub const KINDS: &[(Kind, &str)] = &[(Kind::GitBash, "bash"), (Kind::Pwsh, "PowerShell 7")];

impl Kind {
    pub fn label(self) -> &'static str {
        KINDS.iter().find(|k| k.0 == self).map_or("Shell", |k| k.1)
    }

    /// The program, if it is installed.
    pub fn program(self) -> Option<PathBuf> {
        match self {
            Kind::Pwsh => which("pwsh"),
            Kind::PowerShell => which("powershell"),
            Kind::Cmd => which("cmd"),
            Kind::GitBash if cfg!(windows) => git_bash(),
            Kind::GitBash => which("bash"),
            // wsl.exe ships with Windows; it is only usable once a distribution is installed.
            Kind::Wsl => which("wsl").filter(|w| {
                let mut c = std::process::Command::new(w);
                c.args(["-l", "-q"]);
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    c.creation_flags(0x0800_0000); // no console window
                }
                c.output().is_ok_and(|o| o.status.success())
            }),
        }
    }
}

/// The shells installed here, in menu order.
pub fn available() -> Vec<Kind> {
    KINDS
        .iter()
        .map(|k| k.0)
        .filter(|k| k.program().is_some())
        .collect()
}

fn which(name: &str) -> Option<PathBuf> {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(&exe))
        .find(|p| p.is_file())
}

/// Git for Windows' bash (not System32's bash.exe, which is WSL).
fn git_bash() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut tries: Vec<PathBuf> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|k| env(k))
        .map(|p| p.join("Git"))
        .collect();
    tries.extend(env("LOCALAPPDATA").map(|p| p.join("Programs").join("Git")));
    // git.exe lives in Git\cmd or Git\bin
    tries.extend(which("git").and_then(|g| Some(g.parent()?.parent()?.to_path_buf())));
    tries
        .into_iter()
        .map(|g| g.join("bin").join("bash.exe"))
        .find(|p| p.is_file())
}

const MARK: &[u8] = b"\x1b]133;";
const HISTORY: usize = 10_000;

struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Answers the emulator wants sent back to the program (cursor position reports).
#[derive(Clone, Default)]
pub struct Replies(Arc<Mutex<Vec<String>>>);

impl EventListener for Replies {
    fn send_event(&self, e: Event) {
        if let Event::PtyWrite(s) = e {
            self.0.lock().unwrap().push(s);
        }
    }
}

/// One command and its output. Lines count from the top of the scrollback.
///
/// ConPTY can pass the prompt marks along before the text around them is drawn, so
/// edges come from where the cursor sits when the next command starts, and the
/// marks only say when a command finished and how.
#[derive(Clone, Debug)]
pub struct Block {
    pub command: String,
    pub start: usize,
    pub end: Option<usize>,
    /// The shell reported the command finished.
    pub done: bool,
    pub exit: Option<i32>,
    pub started: Instant,
    pub took: Option<Duration>,
}

/// A styled stretch of a row: byte range, colours as 0xRRGGBBAA, bold.
pub type Run = (std::ops::Range<usize>, u32, Option<u32>, bool);

/// The emulator plus block bookkeeping; no process, so it can be tested.
pub struct Screen {
    pub term: Term<Replies>,
    parser: Processor,
    pub replies: Replies,
    pub blocks: Vec<Block>,
    /// The shell is at its prompt, waiting for a command.
    pub idle: bool,
    pub cwd: String,
    held: Vec<u8>,
}

impl Screen {
    pub fn new(cols: usize, lines: usize) -> Self {
        let replies = Replies::default();
        let config = Config {
            scrolling_history: HISTORY,
            ..Default::default()
        };
        Self {
            term: Term::new(config, &Size { cols, lines }, replies.clone()),
            parser: Processor::new(),
            replies,
            blocks: vec![],
            idle: false,
            cwd: String::new(),
            held: vec![],
        }
    }

    pub fn running(&self) -> bool {
        !self.idle
    }

    pub fn alt_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// The program asked for mouse events (vim, htop, less with --mouse).
    pub fn mouse_mode(&self) -> bool {
        self.term.mode().intersects(TermMode::MOUSE_MODE)
    }

    /// Mouse drags are wanted too.
    pub fn mouse_drag(&self) -> bool {
        self.term.mode().intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
    }

    /// The wheel should become arrow keys (full-screen programs without mouse mode).
    pub fn alternate_scroll(&self) -> bool {
        self.term.mode().contains(TermMode::ALTERNATE_SCROLL)
    }

    /// The bytes that report a mouse event: `button` 0 left, 1 middle, 2 right,
    /// 32 + button for a drag, 64 / 65 wheel up / down; `col` and `row` count from 0
    /// on the visible screen.
    pub fn mouse_report(&self, button: u8, col: usize, row: usize, press: bool) -> Vec<u8> {
        if self.term.mode().contains(TermMode::SGR_MOUSE) {
            return format!("\x1b[<{button};{};{}{}", col + 1, row + 1, if press { 'M' } else { 'm' })
                .into_bytes();
        }
        let b = if press { button } else { 3 };
        let enc = |n: usize| (32 + n + 1).min(255) as u8;
        vec![0x1b, b'[', b'M', 32 + b, enc(col), enc(row)]
    }

    pub fn app_cursor(&self) -> bool {
        self.term.mode().contains(TermMode::APP_CURSOR)
    }

    fn history(&self) -> usize {
        self.term.grid().history_size()
    }

    /// The cursor as (line from the top of the scrollback, column).
    pub fn cursor(&self) -> (usize, usize) {
        let p = self.term.grid().cursor.point;
        (
            (self.history() as i32 + p.line.0).max(0) as usize,
            p.column.0,
        )
    }

    /// Rows worth showing: everything up to the waiting prompt, or to the cursor.
    pub fn rows(&self) -> usize {
        self.cursor().0 + !self.idle as usize
    }

    /// Lines the program can see (the alternate screen, for vim and the like).
    pub fn screen_range(&self) -> std::ops::Range<usize> {
        let h = self.history();
        h..h + self.term.grid().screen_lines()
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        let mut data = std::mem::take(&mut self.held);
        data.extend_from_slice(bytes);
        let mut rest = &data[..];
        while let Some(at) = find(rest, MARK) {
            let body = &rest[at + MARK.len()..];
            let end = body.iter().position(|&b| b == 0x07 || b == 0x1b);
            // ESC ends it only with the backslash after, which may come in the next read.
            let end = end.filter(|&e| body[e] == 0x07 || e + 1 < body.len());
            let Some(end) = end else {
                self.parser.advance(&mut self.term, &rest[..at]);
                self.held = rest[at..].to_vec(); // the mark continues in the next read
                return;
            };
            self.parser.advance(&mut self.term, &rest[..at]);
            self.mark(&String::from_utf8_lossy(&body[..end]));
            let skip = if body[end] == 0x1b { 2 } else { 1 }; // BEL or ESC \
            rest = &body[(end + skip).min(body.len())..];
        }
        // The start of a mark may be cut off at the end of this read.
        let keep = (1..MARK.len())
            .rev()
            .find(|&k| rest.ends_with(&MARK[..k]))
            .unwrap_or(0);
        self.parser
            .advance(&mut self.term, &rest[..rest.len() - keep]);
        self.held = rest[rest.len() - keep..].to_vec();
    }

    fn mark(&mut self, m: &str) {
        if let Some(code) = m.strip_prefix("D;") {
            if let Some(b) = self.blocks.last_mut().filter(|b| !b.done) {
                b.done = true;
                b.exit = code.trim().parse().ok();
                b.took = Some(b.started.elapsed());
            }
        } else if let Some(cwd) = m.strip_prefix("A") {
            self.idle = true;
            self.cwd = cwd.trim_start_matches(';').to_string();
        }
    }

    /// Starts a block for a command about to be sent to the shell.
    pub fn begin(&mut self, command: &str) {
        let start = self.cursor().0;
        if let Some(b) = self.blocks.last_mut().filter(|b| b.end.is_none()) {
            b.end = Some(start);
        }
        self.idle = false;
        self.blocks.push(Block {
            command: command.to_string(),
            start,
            end: None,
            done: false,
            exit: None,
            started: Instant::now(),
            took: None,
        });
    }

    /// Where block `i` stops (exclusive).
    pub fn block_end(&self, i: usize) -> usize {
        self.blocks[i].end.unwrap_or_else(|| self.rows())
    }

    /// The text of a row and how to colour it.
    pub fn row(&self, abs: usize) -> (String, Vec<Run>) {
        let grid = self.term.grid();
        let line = Line(abs as i32 - self.history() as i32);
        if line.0 >= grid.screen_lines() as i32 {
            return (String::new(), vec![]);
        }
        let row = &grid[line];
        let (mut text, mut runs) = (String::new(), Vec::<Run>::new());
        let cols = grid.columns();
        let last = (0..cols)
            .rev()
            .find(|&c| {
                let cell = &row[Column(c)];
                cell.c != ' ' || !matches!(cell.bg, Color::Named(NamedColor::Background))
            })
            .map_or(0, |c| c + 1);
        for c in 0..last {
            let cell = &row[Column(c)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let (mut fg, mut bg) = (self.colour(cell.fg), self.colour_bg(cell.bg));
            if cell.flags.contains(Flags::INVERSE) {
                let f = fg;
                fg = bg.unwrap_or(DEFAULT_BG);
                bg = Some(f);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = dim(fg);
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let ch = if cell.flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };
            let s = text.len();
            text.push(ch);
            match runs.last_mut() {
                Some(r) if r.1 == fg && r.2 == bg && r.3 == bold => r.0.end = text.len(),
                _ => runs.push((s..text.len(), fg, bg, bold)),
            }
        }
        (text, runs)
    }

    /// Plain text of rows `a..b`, for copying a block.
    pub fn text(&self, a: usize, b: usize) -> String {
        (a..b)
            .map(|r| self.row(r).0)
            .collect::<Vec<_>>()
            .join("\n")
            .trim_end()
            .to_string()
    }

    fn rgb(&self, i: usize) -> Option<u32> {
        self.term.colors()[i].map(|Rgb { r, g, b }| pack(r, g, b))
    }

    fn colour(&self, c: Color) -> u32 {
        match c {
            Color::Spec(Rgb { r, g, b }) => pack(r, g, b),
            Color::Indexed(i) => self.rgb(i as usize).unwrap_or_else(|| indexed(i)),
            Color::Named(n) => self.rgb(n as usize).unwrap_or_else(|| named(n)),
        }
    }

    fn colour_bg(&self, c: Color) -> Option<u32> {
        match c {
            Color::Named(NamedColor::Background) => None,
            c => Some(self.colour(c)),
        }
    }

    pub fn resize(&mut self, cols: usize, lines: usize) {
        let before = self.history();
        self.term.resize(Size { cols, lines });
        // Lines that moved into or out of the scrollback shift every mark.
        let moved = self.history() as isize - before as isize;
        let shift = |l: usize| (l as isize + moved).max(0) as usize;
        if moved != 0 {
            for b in &mut self.blocks {
                b.start = shift(b.start);
                b.end = b.end.map(shift);
            }
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

const fn pack(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) << 24 | (g as u32) << 16 | (b as u32) << 8 | 0xff
}

pub const DEFAULT_FG: u32 = 0xd6d6ddff;
const DEFAULT_BG: u32 = 0x1a1a1aff;

/// The 16 ANSI colours (VS Code's dark terminal palette, readable on the card).
const ANSI: [u32; 16] = [
    0x4d4d4dff, 0xf14c4cff, 0x23d18bff, 0xe5e510ff, 0x3b8eeaff, 0xd670d6ff, 0x29b8dbff, 0xccccccff,
    0x8b8b93ff, 0xf14c4cff, 0x23d18bff, 0xf5f543ff, 0x3b8eeaff, 0xd670d6ff, 0x29b8dbff, 0xffffffff,
];

fn named(n: NamedColor) -> u32 {
    let i = n as usize;
    match n {
        NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::Cursor => DEFAULT_FG,
        NamedColor::Background => DEFAULT_BG,
        NamedColor::DimForeground => dim(DEFAULT_FG),
        _ if i < 16 => ANSI[i],
        // Dim variants follow DimBlack.
        _ => dim(ANSI[(i - NamedColor::DimBlack as usize) % 8]),
    }
}

fn indexed(i: u8) -> u32 {
    match i {
        0..16 => ANSI[i as usize],
        16..232 => {
            let i = i - 16;
            let v = |x: u8| if x == 0 { 0 } else { 55 + x * 40 };
            pack(v(i / 36), v(i / 6 % 6), v(i % 6))
        }
        _ => {
            let g = 8 + (i - 232) * 10;
            pack(g, g, g)
        }
    }
}

fn dim(c: u32) -> u32 {
    let ch = |s: u32| ((c >> s & 0xff) * 2 / 3) << s;
    ch(24) | ch(16) | ch(8) | 0xff
}

/// A running shell.
pub struct Shell {
    pub screen: Screen,
    pub name: &'static str,
    pub kind: Kind,
    rx: mpsc::Receiver<Vec<u8>>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    _child: Box<dyn Child + Send + Sync>,
    pub exited: bool,
    /// A command sent before the shell's first prompt; typed then (a fresh PowerShell drops
    /// or mangles input that arrives while it is still starting).
    queued: Option<String>,
    born: std::time::Instant,
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self._child.kill();
    }
}

impl Shell {
    /// Starts shell `kind` in `dir`; if it is not installed, the first one that is.
    pub fn spawn(dir: &Path, cols: usize, lines: usize, kind: Kind) -> Result<Self, String> {
        // Children inherit "ignore Ctrl+C" from us (KI may be started that way, e.g. from
        // Git Bash), and then Ctrl+C in the terminal stops nothing. Turn it back on.
        #[cfg(windows)]
        {
            unsafe extern "system" {
                fn SetConsoleCtrlHandler(handler: *const (), add: i32) -> i32;
            }
            unsafe { SetConsoleCtrlHandler(std::ptr::null(), 0) };
        }
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: lines as u16,
                cols: cols as u16,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| e.to_string())?;
        let mut last_err = String::from("no shell found");
        let tries = std::iter::once(kind).chain(available().into_iter().filter(|&k| k != kind));
        for kind in tries {
            let Some(exe) = kind.program() else { continue };
            let name = kind.label();
            let mut cmd = CommandBuilder::new(exe);
            match kind {
                Kind::Pwsh | Kind::PowerShell => {
                    cmd.args(["-NoLogo", "-NoExit", "-Command", PS_INIT]);
                }
                Kind::Cmd => {
                    cmd.args(["/k", &format!("prompt {CMD_PROMPT}")]);
                }
                Kind::GitBash => {
                    cmd.arg("-i");
                    cmd.env("PROMPT_COMMAND", BASH_PROMPT);
                }
                Kind::Wsl => {
                    // A project inside WSL: its own distribution, in its folder.
                    if let Some(d) = crate::remote::wsl_distro(dir) {
                        let s = dir.to_string_lossy();
                        let linux: String = s.splitn(5, '\\').nth(4).unwrap_or("").replace('\\', "/");
                        cmd.args(["-d", &d, "--cd", &format!("/{linux}")]);
                    }
                    cmd.args(["-e", "bash", "-i"]);
                    cmd.env("PROMPT_COMMAND", BASH_PROMPT);
                    cmd.env("WSLENV", "PROMPT_COMMAND/u");
                }
            }
            cmd.cwd(dir);
            cmd.env("TERM", "xterm-256color");
            match pty.slave.spawn_command(cmd) {
                Ok(child) => {
                    let mut reader = pty.master.try_clone_reader().map_err(|e| e.to_string())?;
                    let writer = pty.master.take_writer().map_err(|e| e.to_string())?;
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        let mut buf = [0u8; 16 * 1024];
                        while let Ok(n) = reader.read(&mut buf) {
                            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    });
                    return Ok(Self {
                        screen: Screen::new(cols, lines),
                        name,
                        kind,
                        rx,
                        writer,
                        master: pty.master,
                        _child: child,
                        exited: false,
                        queued: None,
                        born: std::time::Instant::now(),
                    });
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(format!("Could not start a shell: {last_err}"))
    }

    /// Takes in what the shell printed. True when anything changed.
    pub fn pump(&mut self) -> bool {
        let mut got = false;
        loop {
            match self.rx.try_recv() {
                Ok(chunk) => {
                    self.screen.feed(&chunk);
                    got = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    got |= !self.exited;
                    self.exited = true;
                    break;
                }
            }
        }
        let replies = std::mem::take(&mut *self.screen.replies.0.lock().unwrap());
        for r in replies {
            self.write(r.as_bytes());
        }
        if self.queued.is_some() && self.started() {
            let c = self.queued.take().unwrap();
            self.run(&c);
            got = true;
        }
        got
    }

    pub fn write(&mut self, bytes: &[u8]) {
        let _ = self.writer.write_all(bytes);
        let _ = self.writer.flush();
    }

    /// Runs a command typed in the input box as a new block.
    /// The shell has shown its first prompt (cwd comes with it), or had 5 s to.
    fn started(&self) -> bool {
        !self.screen.cwd.is_empty() || self.born.elapsed() > std::time::Duration::from_secs(5)
    }

    pub fn run(&mut self, command: &str) {
        if !self.started() {
            self.queued = Some(command.to_string());
            return;
        }
        self.screen.begin(command);
        self.write(format!("{command}\r").as_bytes());
    }

    pub fn resize(&mut self, cols: usize, lines: usize) {
        let g = self.screen.term.grid();
        if (g.columns(), g.screen_lines()) == (cols, lines) {
            return;
        }
        self.screen.resize(cols, lines);
        let _ = self.master.resize(PtySize {
            rows: lines as u16,
            cols: cols as u16,
            pixel_width: 0,
            pixel_height: 0,
        });
    }

    /// Clears every block and the screen.
    pub fn clear(&mut self) {
        let g = self.screen.term.grid();
        self.screen = Screen::new(g.columns(), g.screen_lines());
        self.write(match self.kind {
            Kind::Pwsh | Kind::PowerShell => b"Clear-Host\r".as_slice(),
            Kind::Cmd => b"cls\r",
            Kind::GitBash | Kind::Wsl => b"clear\r",
        });
    }
}

/// Bytes a key press sends to a program running in the terminal.
pub fn key_bytes(
    key: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
    app_cursor: bool,
) -> Option<Vec<u8>> {
    let arrow = |c: char| {
        if app_cursor {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[{c}")
        }
    };
    let s: String = match key {
        "enter" => "\r".into(),
        "backspace" => if ctrl { "\x08" } else { "\x7f" }.into(),
        "tab" => if shift { "\x1b[Z" } else { "\t" }.into(),
        "escape" => "\x1b".into(),
        "up" => arrow('A'),
        "down" => arrow('B'),
        "right" => arrow('C'),
        "left" => arrow('D'),
        "home" => "\x1b[H".into(),
        "end" => "\x1b[F".into(),
        "delete" => "\x1b[3~".into(),
        "insert" => "\x1b[2~".into(),
        "pageup" => "\x1b[5~".into(),
        "pagedown" => "\x1b[6~".into(),
        "space" if ctrl => "\0".into(),
        k if ctrl && k.len() == 1 => {
            let c = k.as_bytes()[0].to_ascii_lowercase();
            match c {
                b'a'..=b'z' => ((c - b'a' + 1) as char).to_string(),
                b'[' => "\x1b".into(),
                b'\\' => "\x1c".into(),
                b']' => "\x1d".into(),
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(if alt {
        [b"\x1b", s.as_bytes()].concat()
    } else {
        s.into_bytes()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_reports_follow_the_mode() {
        let mut s = Screen::new(80, 24);
        assert!(!s.mouse_mode());
        s.feed(b"\x1b[?1000h\x1b[?1006h");
        assert!(s.mouse_mode());
        assert_eq!(s.mouse_report(0, 4, 2, true), b"\x1b[<0;5;3M");
        assert_eq!(s.mouse_report(0, 4, 2, false), b"\x1b[<0;5;3m");
        s.feed(b"\x1b[?1006l");
        assert_eq!(s.mouse_report(65, 0, 0, true), [0x1b, b'[', b'M', 32 + 65, 33, 33]);
    }

    #[test]
    fn prompt_marks_make_blocks() {
        let mut s = Screen::new(40, 10);
        s.feed(b"\x1b]133;D;0\x07\x1b]133;A;C:\\work\x07");
        assert!(s.idle && s.cwd == "C:\\work");
        s.begin("echo hi");
        assert!(s.running());
        // The marks may arrive before the text they follow.
        s.feed(b"\x1b]133;D;0\x07\x1b]133;A;C:\\work\x07echo hi\r\nhi\r\n");
        let b = &s.blocks[0];
        assert_eq!((b.start, b.done, b.exit), (0, true, Some(0)));
        assert_eq!((s.block_end(0), s.rows()), (2, 2));
        assert_eq!(s.text(0, 2), "echo hi\nhi");
        s.begin("dir");
        assert_eq!(s.blocks[0].end, Some(2));
        assert_eq!(s.blocks[1].start, 2);
    }

    #[test]
    fn a_mark_split_across_reads_still_counts() {
        let mut s = Screen::new(40, 10);
        s.begin("bad");
        s.feed(b"oops\r\n\x1b]13");
        s.feed(b"3;D;1\x07\x1b]133;A;C:\\x\x07");
        assert_eq!(s.blocks[0].exit, Some(1));
        assert!(s.blocks[0].done);
        // ESC \ cut between two reads (Command Prompt).
        s.feed(b"\x1b]133;A;C:\\y\x1b");
        s.feed(b"\\");
        assert_eq!(s.cwd, "C:\\y");
        assert_eq!(s.row(s.cursor().0).0.trim(), "");
    }

    #[test]
    fn colours_and_rows() {
        let mut s = Screen::new(20, 4);
        s.feed(b"\x1b[31mred\x1b[0m ok");
        let (text, runs) = s.row(0);
        assert_eq!(text, "red ok");
        assert_eq!(runs[0], (0..3, ANSI[1], None, false));
        assert_eq!(runs[1].1, DEFAULT_FG);
    }

    #[test]
    fn keys_to_bytes() {
        assert_eq!(key_bytes("c", true, false, false, false), Some(vec![3]));
        assert_eq!(
            key_bytes("up", false, false, false, true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(key_bytes("x", false, true, false, false), None);
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// Needs PowerShell; run with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn ctrl_c_stops_a_running_program() {
        let wait = |s: &mut Shell, want_idle: bool| {
            for _ in 0..200 {
                s.pump();
                if s.screen.idle == want_idle {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            false
        };
        let mut s = Shell::spawn(&std::env::temp_dir(), 80, 24, Kind::Pwsh).unwrap();
        assert!(wait(&mut s, true), "prompt never came");
        s.run("ping -t 127.0.0.1");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        s.pump();
        assert!(s.screen.running());
        s.write(&key_bytes("c", true, false, false, false).unwrap());
        let ok = wait(&mut s, true);
        assert!(ok, "Ctrl+C did not stop ping");
    }

    /// Every block's first row is its command, even after the screen scrolled.
    #[test]
    #[ignore]
    fn blocks_stay_on_their_commands() {
        let mut s = Shell::spawn(&std::env::temp_dir(), 80, 10, Kind::Pwsh).unwrap();
        let idle = |s: &mut Shell| {
            for _ in 0..200 {
                s.pump();
                if s.screen.idle {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("no prompt");
        };
        idle(&mut s);
        for c in ["echo one", "1..25", "echo two", "1..3", "echo three"] {
            s.run(c);
            std::thread::sleep(std::time::Duration::from_millis(100));
            idle(&mut s);
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        s.pump();
        for b in &s.screen.blocks {
            assert!(
                s.screen.row(b.start).0.contains(&b.command),
                "{}",
                b.command
            );
        }
    }
}

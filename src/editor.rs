//! The text buffer behind an editor tab: lines, cursor and selection, edits, undo.
//! Columns count chars; tabs are shown as spaces up to the next stop of 4.

use std::{ops::Range, path::Path};

use gpui::{FontStyle, HighlightStyle, SharedString};
use crate::theme::rgba;

use crate::{
    syntax::{self, Kind},
    theme::*,
};

static TAB_SIZE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(4);

/// Columns per tab stop (Settings, Tab size).
fn tab() -> usize {
    TAB_SIZE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_tab_size(n: usize) {
    TAB_SIZE.store(n.clamp(1, 16), std::sync::atomic::Ordering::Relaxed);
}

static AUTO_CLOSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Settings, Close brackets and quotes.
pub fn set_auto_close(on: bool) {
    AUTO_CLOSE.store(on, std::sync::atomic::Ordering::Relaxed);
}

const PAIRS: [(char, char); 6] = [
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('"', '"'),
    ('\'', '\''),
    ('`', '`'),
];
const MAX_UNDO: usize = 1000;
/// Bigger files are shown without colours.
const MAX_HIGHLIGHT: usize = 2 << 20;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Pos {
    pub row: usize,
    pub col: usize,
}

impl Pos {
    pub fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }
}

pub(crate) fn style_for(kind: Kind) -> HighlightStyle {
    let color = match kind {
        Kind::Keyword => SYN_KEYWORD,
        Kind::String => SYN_STRING,
        Kind::Function | Kind::Type => SYN_FUNCTION,
        Kind::Number => SYN_NUMBER,
        Kind::SelfKw => SYN_SELF,
        Kind::Comment => SYN_COMMENT,
        Kind::Tag => SYN_KEYWORD,
    };
    HighlightStyle {
        color: Some(rgba(color).into()),
        font_style: (kind == Kind::Comment).then_some(FontStyle::Italic),
        ..Default::default()
    }
}

fn byte(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map_or(s.len(), |(i, _)| i)
}

#[derive(PartialEq, Clone, Copy)]
enum Class {
    Space,
    Word,
    Punct,
}
fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

pub struct Line {
    /// As stored in the file.
    pub text: SharedString,
    /// Tabs expanded; this is what is drawn and highlighted.
    pub display: SharedString,
    pub highlights: Vec<(Range<usize>, HighlightStyle)>,
    /// Inlay hints from the language server: (char column it sits before, label). Drawn
    /// in `display` but never part of `text`; the caret steps over them.
    pub inlays: Vec<(usize, SharedString)>,
    /// Where the inlay labels sit in `display` (bytes).
    pub hints: Vec<Range<usize>>,
    /// Display columns.
    pub width: usize,
    /// Laid-out width in pixels for (zoom %, px), filled in by the view when needed.
    pub measured: std::cell::Cell<Option<(u32, f32)>>,
}

impl Line {
    fn new(text: SharedString) -> Self {
        let mut l = Self {
            display: text.clone(),
            width: 0,
            measured: Default::default(),
            text,
            highlights: vec![],
            inlays: vec![],
            hints: vec![],
        };
        l.lay();
        l
    }

    /// Builds `display`: tabs out to their stops, inlay labels put in.
    fn lay(&mut self) {
        self.hints.clear();
        if self.inlays.is_empty() && !self.text.contains('\t') {
            self.display = self.text.clone();
        } else {
            let (mut s, mut v, mut k) = (String::new(), 0, 0);
            let n = self.text.chars().count();
            for (i, c) in self.text.chars().chain(std::iter::once('\n')).enumerate() {
                while k < self.inlays.len() && (self.inlays[k].0 <= i || i == n) {
                    let a = s.len();
                    s += &self.inlays[k].1;
                    self.hints.push(a..s.len());
                    k += 1;
                }
                if i == n {
                    break;
                }
                if c == '\t' {
                    let w = tab() - v % tab();
                    s.extend(std::iter::repeat_n(' ', w));
                    v += w;
                } else {
                    s.push(c);
                    v += 1;
                }
            }
            self.display = s.into();
        }
        self.width = self.display.chars().count();
        self.measured.set(None);
    }

    /// Display columns the inlay labels take before char `col` (`at`: those sitting at it too).
    fn inlay_w(&self, col: usize, at: bool) -> usize {
        self.inlays
            .iter()
            .filter(|(c, _)| *c < col || (at && *c == col))
            .map(|(_, l)| l.chars().count())
            .sum()
    }

    pub fn len(&self) -> usize {
        self.text.chars().count()
    }

    /// Display column of the caret before char `col` (in front of an inlay sitting there).
    pub fn vcol(&self, col: usize) -> usize {
        let v = self.text.chars().take(col).fold(0, |v, c| {
            if c == '\t' {
                v + tab() - v % tab()
            } else {
                v + 1
            }
        });
        v + self.inlay_w(col, false)
    }

    fn byte_at(&self, v: usize) -> usize {
        self.display
            .char_indices()
            .nth(v)
            .map_or(self.display.len(), |(i, _)| i)
    }

    /// Byte offset in `display` of the caret before char `col`.
    pub fn dbyte(&self, col: usize) -> usize {
        self.byte_at(self.vcol(col))
    }

    /// Byte offset in `display` where char `col` itself is drawn (after an inlay sitting there).
    pub fn cbyte(&self, col: usize) -> usize {
        self.byte_at(self.vcol(col) + self.inlay_w(col, true) - self.inlay_w(col, false))
    }

    /// Char column for a byte offset in `display` (inside a tab: the nearer side).
    pub fn col_at_dbyte(&self, b: usize) -> usize {
        self.col_at(self.display[..b.min(self.display.len())].chars().count() as f32)
    }

    /// Char column closest to display column `v` (fractional, from a mouse x).
    pub fn col_at(&self, v: f32) -> usize {
        let (mut x, mut tv, mut k) = (0, 0, 0);
        for (i, c) in self.text.chars().enumerate() {
            // on an inlay label: the column it sits before
            while k < self.inlays.len() && self.inlays[k].0 <= i {
                x += self.inlays[k].1.chars().count();
                k += 1;
                if v < x as f32 {
                    return i;
                }
            }
            let w = if c == '\t' { tab() - tv % tab() } else { 1 };
            if v < x as f32 + w as f32 / 2. {
                return i;
            }
            x += w;
            tv += w;
        }
        self.len()
    }
}

struct Snap {
    lines: Vec<SharedString>,
    cur: Pos,
    anchor: Pos,
    id: u64,
}

pub struct Buffer {
    pub lines: Vec<Line>,
    pub cur: Pos,
    pub anchor: Pos,
    /// Binary, unreadable or non-UTF-8 files are shown but never edited or saved.
    pub readonly: bool,
    /// Text an input method is still composing (underlined until committed).
    pub marked: Option<(Pos, Pos)>,
    pub lang: Option<&'static syntax::Lang>,
    /// An installed extension's TextMate grammar, when no built-in one covers the file.
    pub tm: Option<std::sync::Arc<crate::tm::Grammar>>,
    tm_memo: crate::tm::Memo,
    /// Coloured once the grammar has compiled (see `tm_tick`).
    pub tm_wait: bool,
    pub crlf: bool,
    final_newline: bool,
    /// How the file is stored: "UTF-8", "UTF-8 BOM", "UTF-16 LE", "UTF-16 BE" or "Latin-1".
    pub encoding: &'static str,
    /// Display column kept while moving up and down.
    goal: Option<usize>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    /// The last edit was typing, so the next typed text joins its undo step.
    typing: bool,
    id: u64,
    next_id: u64,
    saved_id: u64,
    /// Counts every change (undo too), so others can tell the text moved on.
    pub edits: u64,
    /// Folded regions: (header row, last hidden row), sorted, never nested.
    pub folds: Vec<(usize, usize)>,
    /// Blocks the language server says fold (first row, last hidden row), at edit count `.1`.
    pub lsp_folds: (Vec<(usize, usize)>, u64),
    /// Colours from the language server for files no grammar covers: (row, char columns, kind).
    pub semantic: Vec<(usize, Range<usize>, Kind)>,
    /// Line moves since the owner last looked: (first row, last row, delta) per edit.
    /// Rows after `last` moved by `delta`; rows strictly inside the range were removed.
    pub shifts: Vec<(usize, usize, isize)>,
    /// More carets besides `cur`: (caret, anchor) each.
    pub extra: Vec<(Pos, Pos)>,
    /// Inside `each`: edits are logged so other carets can follow, and only the first
    /// caret's edit takes an undo snapshot.
    in_each: bool,
    no_snapshot: bool,
    log: Vec<(Pos, Pos, Pos)>,
}

/// Where `p` lands after `a..b` was replaced by text ending at `end`.
/// Where the rows of a wrapped line start (byte offsets into `display`, the first is 0).
/// `x` gives the caret x before a byte; the first row is at most `w` wide, the rest
/// `w - ind` (they start indented), and a row breaks after a space when one is in reach.
pub fn wrap_starts(display: &str, x: &dyn Fn(usize) -> f32, w0: f32, ind: f32) -> Vec<usize> {
    let bounds: Vec<usize> = display
        .char_indices()
        .map(|(i, _)| i)
        .chain([display.len()])
        .collect();
    let (mut starts, mut s, mut k) = (vec![0], 0, 0);
    loop {
        let x0 = x(s);
        let w = if starts.len() == 1 { w0 } else { w0 - ind };
        if x(display.len()) - x0 <= w {
            return starts;
        }
        let mut j = k + 1; // furthest boundary that still fits, at least one character
        while j + 1 < bounds.len() && x(bounds[j + 1]) - x0 <= w {
            j += 1;
        }
        let mut e = bounds[j];
        if e == display.len() {
            return starts;
        }
        if let Some(sp) = display[s..e].rfind(' ')
            && sp > 0
        {
            e = s + sp + 1;
        }
        k = bounds.iter().position(|&b| b == e).unwrap();
        starts.push(e);
        s = e;
    }
}

fn shift(p: Pos, a: Pos, b: Pos, end: Pos) -> Pos {
    if p < a {
        p
    } else if p < b {
        end
    } else if p.row == b.row {
        Pos::new(end.row, end.col + (p.col - b.col))
    } else {
        Pos::new(p.row - b.row + end.row, p.col)
    }
}

impl Buffer {
    pub fn from_text(text: &str, lang: Option<&'static syntax::Lang>) -> Self {
        let crlf = text.contains("\r\n");
        let final_newline = text.ends_with('\n');
        let mut raw: Vec<&str> = text.split('\n').collect();
        if final_newline {
            raw.pop();
        }
        let lines = raw
            .into_iter()
            .map(|l| {
                let l = if crlf {
                    l.strip_suffix('\r').unwrap_or(l)
                } else {
                    l
                };
                Line::new(l.to_string().into())
            })
            .collect();
        let mut b = Self {
            lines,
            cur: Pos::default(),
            anchor: Pos::default(),
            readonly: false,
            marked: None,
            lang,
            crlf,
            encoding: "UTF-8",
            final_newline,
            goal: None,
            undo: vec![],
            redo: vec![],
            typing: false,
            id: 0,
            next_id: 1,
            saved_id: 0,
            edits: 0,
            folds: vec![],
            lsp_folds: (vec![], u64::MAX),
            tm: None,
            tm_memo: Default::default(),
            tm_wait: false,
            semantic: vec![],
            shifts: vec![],
            extra: vec![],
            in_each: false,
            no_snapshot: false,
            log: vec![],
        };
        if b.lines.is_empty() {
            b.lines.push(Line::new("".into()));
        }
        b.rehighlight();
        b
    }

    fn note(msg: String) -> Self {
        let mut b = Self::from_text(&msg, None);
        b.readonly = true;
        b
    }

    /// Replaces a..b with `s` as one undo step (for changes made from outside, like a git revert).
    pub fn replace_text(&mut self, a: Pos, b: Pos, s: &str) {
        self.replace(a, b, s, false);
    }

    /// Merge conflicts as rows of (<<<<<<<, end of current, =======, >>>>>>>); a
    /// ||||||| base block ends the current side early.
    pub fn conflicts(&self) -> Vec<(usize, usize, usize, usize)> {
        let mut out = vec![];
        let mut open: Option<(usize, Option<usize>, Option<usize>)> = None;
        for (r, l) in self.lines.iter().enumerate() {
            let t = &*l.text;
            if t.starts_with("<<<<<<<") {
                open = Some((r, None, None));
            } else if let Some((s, base, mid)) = &mut open {
                if mid.is_none() && t.starts_with("|||||||") {
                    *base = Some(r);
                } else if mid.is_none() && t.starts_with("=======") {
                    *mid = Some(r);
                } else if t.starts_with(">>>>>>>") {
                    if let Some(m) = *mid {
                        out.push((*s, base.unwrap_or(m), m, r));
                    }
                    open = None;
                }
            }
        }
        out
    }

    /// Settles the conflict starting on `start`: keep 0 current, 1 incoming, 2 both.
    pub fn resolve(&mut self, start: usize, keep: u8) {
        let Some((s, b, m, e)) = self.conflicts().into_iter().find(|c| c.0 == start) else { return };
        let rows = |a: usize, z: usize| (a..z).map(|r| self.lines[r].text.to_string()).collect::<Vec<_>>();
        let mut kept = vec![];
        if keep != 1 {
            kept.extend(rows(s + 1, b));
        }
        if keep != 0 {
            kept.extend(rows(m + 1, e));
        }
        if kept.is_empty() && e + 1 < self.lines.len() {
            self.replace(Pos::new(s, 0), Pos::new(e + 1, 0), "", false);
        } else {
            let end = Pos::new(e, self.lines[e].len());
            self.replace(Pos::new(s, 0), end, &kept.join("\n"), false);
        }
        self.move_to(Pos::new(s, 0), false);
    }

    pub fn load(path: &Path) -> Self {
        let lang = syntax::for_path(path);
        match std::fs::read(path) {
            Ok(bytes) => match decode(&bytes) {
                Some((t, encoding)) => {
                    let mut b = Self { encoding, ..Self::from_text(&t, lang) };
                    if lang.is_none() {
                        b.tm = crate::tm::for_path(path);
                        if b.tm.is_some() {
                            b.rehighlight();
                        }
                    }
                    b
                }
                None => Self::note("(binary file)".into()),
            },
            Err(e) => Self::note(format!("(cannot read: {e})")),
        }
    }

    pub fn text(&self) -> String {
        let nl = if self.crlf { "\r\n" } else { "\n" };
        let mut s = self
            .lines
            .iter()
            .map(|l| &*l.text)
            .collect::<Vec<_>>()
            .join(nl);
        if self.final_newline {
            s += nl;
        }
        s
    }

    /// The text as bytes in the file's encoding (UTF-8 when Latin-1 can't hold it).
    pub fn encoded(&self) -> Vec<u8> {
        let t = self.text();
        match self.encoding {
            "UTF-8 BOM" => [b"\xEF\xBB\xBF".as_slice(), t.as_bytes()].concat(),
            "UTF-16 LE" => [0xFF, 0xFE].into_iter().chain(t.encode_utf16().flat_map(u16::to_le_bytes)).collect(),
            "UTF-16 BE" => [0xFE, 0xFF].into_iter().chain(t.encode_utf16().flat_map(u16::to_be_bytes)).collect(),
            "Latin-1" if t.chars().all(|c| (c as u32) < 256) => t.chars().map(|c| c as u8).collect(),
            _ => t.into_bytes(),
        }
    }

    /// Takes in the file's text after it changed on disk, as one undo step, keeping
    /// the cursor where it was. False when nothing differs.
    pub fn reload_from(&mut self, text: &str) -> bool {
        if self.readonly || text == self.text() {
            return false;
        }
        let (cur, anchor) = (self.cur, self.anchor);
        self.crlf = text.contains("\r\n");
        self.final_newline = text.ends_with('\n');
        let body = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .filter(|_| self.final_newline)
            .unwrap_or(text);
        self.set_text(body);
        self.cur = self.clamp(cur);
        self.anchor = self.clamp(anchor);
        self.saved_id = self.id;
        true
    }

    /// Colours every line from a parse of the whole text.
    // ponytail: parses the whole file on every edit; switch to incremental parsing if big files lag.
    fn rehighlight(&mut self) {
        for l in &mut self.lines {
            l.highlights.clear();
        }
        if self.lang.is_some() || self.tm.is_some() {
            self.highlight_syntax();
        } else {
            // Kept through edits until the server answers again; cut to each line's length.
            for (row, cols, kind) in &self.semantic {
                if let Some(l) = self.lines.get_mut(*row) {
                    let n = l.len();
                    if cols.start < n {
                        let (a, b) = (l.cbyte(cols.start), l.dbyte(cols.end.min(n)));
                        l.highlights.push((a..b, style_for(*kind)));
                    }
                }
            }
        }
        let hint = HighlightStyle {
            color: Some(rgba(TEXT_3).into()),
            background_color: Some(rgba(LINE).into()),
            font_style: Some(FontStyle::Normal),
            ..Default::default()
        };
        for l in &mut self.lines {
            if !l.hints.is_empty() {
                l.highlights.extend(l.hints.iter().map(|r| (r.clone(), hint)));
                l.highlights.sort_by_key(|(r, _)| r.start);
            }
        }
    }

    fn highlight_syntax(&mut self) {
        if self.lang.is_none() && self.tm.is_none() {
            return;
        }
        let mut src = String::new();
        let mut starts = vec![];
        for l in &self.lines {
            starts.push(src.len());
            src += &l.text;
            src.push('\n');
        }
        if src.len() > MAX_HIGHLIGHT {
            return;
        }
        let found = match (self.lang, &self.tm) {
            (Some(lang), _) => syntax::highlight(lang, &src),
            (None, Some(g)) if !g.ready.load(std::sync::atomic::Ordering::Acquire) => {
                self.tm_wait = true;
                vec![]
            }
            (None, Some(g)) if src.len() <= MAX_HIGHLIGHT / 4 => g.clone().highlight(&src, &mut self.tm_memo),
            _ => vec![],
        };
        for (r, kind) in found {
            let style = style_for(kind);
            // the line holding r.start, then every line the range runs into
            let mut row = starts.partition_point(|&s| s <= r.start) - 1;
            while row < self.lines.len() && starts[row] < r.end {
                let l = &mut self.lines[row];
                let a = r.start.saturating_sub(starts[row]).min(l.text.len());
                let b = (r.end - starts[row]).min(l.text.len());
                if a < b {
                    let (da, db) = (
                        l.cbyte(l.text[..a].chars().count()),
                        l.dbyte(l.text[..b].chars().count()),
                    );
                    l.highlights.push((da..db, style));
                }
                row += 1;
            }
        }
    }

    /// Lays the lines out again (after the tab size changed).
    pub fn relayout(&mut self) {
        for l in &mut self.lines {
            l.lay();
        }
        self.rehighlight();
    }

    /// Puts in the language server's colours (used when no grammar covers the file).
    /// Colours a file whose grammar was still compiling. True if it did.
    pub fn tm_tick(&mut self) -> bool {
        let ready = self.tm_wait && self.tm.as_ref().is_some_and(|g| g.ready.load(std::sync::atomic::Ordering::Acquire));
        if ready {
            self.tm_wait = false;
            self.rehighlight();
        }
        ready
    }

    pub fn set_semantic(&mut self, tokens: Vec<(usize, Range<usize>, Kind)>) {
        self.semantic = tokens;
        if self.lang.is_none() {
            self.rehighlight();
        }
    }

    /// Puts in the language server's inlay hints: (row, char column, label), replacing all.
    pub fn set_inlays(&mut self, hints: Vec<(usize, usize, SharedString)>) {
        let mut by_row: std::collections::BTreeMap<usize, Vec<(usize, SharedString)>> = Default::default();
        for (r, c, s) in hints {
            if r < self.lines.len() {
                by_row.entry(r).or_default().push((c.min(self.lines[r].len()), s));
            }
        }
        if by_row.is_empty() && self.lines.iter().all(|l| l.inlays.is_empty()) {
            return;
        }
        for (r, l) in self.lines.iter_mut().enumerate() {
            let mut new = by_row.remove(&r).unwrap_or_default();
            new.sort_by_key(|h| h.0);
            if new != l.inlays {
                l.inlays = new;
                l.lay();
            }
        }
        self.rehighlight();
    }

    /// The lines joined with plain newlines.
    pub fn text_lf(&self) -> String {
        self.lines
            .iter()
            .map(|l| &*l.text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Replaces the whole text as one undo step, keeping the cursor where it was.
    pub fn set_text(&mut self, text: &str) {
        let (cur, anchor) = (self.cur, self.anchor);
        let last = self.lines.len() - 1;
        let end = Pos::new(last, self.lines[last].len());
        self.replace(Pos::default(), end, text, false);
        self.cur = self.clamp(cur);
        self.anchor = self.clamp(anchor);
    }

    /// Where the identifier the cursor is in (or right after) starts.
    pub fn word_start(&self) -> Pos {
        let chars: Vec<char> = self.lines[self.cur.row].text.chars().collect();
        let mut c = self.cur.col.min(chars.len());
        while c > 0 && (chars[c - 1].is_alphanumeric() || chars[c - 1] == '_') {
            c -= 1;
        }
        Pos::new(self.cur.row, c)
    }

    pub fn dirty(&self) -> bool {
        self.id != self.saved_id
    }

    pub fn mark_saved(&mut self) {
        self.saved_id = self.id;
    }

    // ---------- cursor and selection ----------

    /// The selection, start before end, or None when it is empty.
    pub fn sel(&self) -> Option<(Pos, Pos)> {
        (self.cur != self.anchor).then(|| (self.cur.min(self.anchor), self.cur.max(self.anchor)))
    }

    pub fn slice(&self, a: Pos, b: Pos) -> String {
        if a.row == b.row {
            let t = &self.lines[a.row].text;
            return t[byte(t, a.col)..byte(t, b.col)].to_string();
        }
        let first = &self.lines[a.row].text;
        let mut s = first[byte(first, a.col)..].to_string();
        for l in &self.lines[a.row + 1..b.row] {
            s += "\n";
            s += &l.text;
        }
        let last = &self.lines[b.row].text;
        s + "\n" + &last[..byte(last, b.col)]
    }

    /// Selected text, or the whole current line (with its newline) when nothing is selected.
    pub fn copy_text(&self) -> String {
        if !self.extra.is_empty() {
            // every caret's selection (or line), top to bottom, one per line
            let mut all: Vec<(Pos, Pos)> = std::iter::once((self.cur, self.anchor))
                .chain(self.extra.iter().copied())
                .collect();
            all.sort_by_key(|c| c.0.min(c.1));
            return all
                .iter()
                .map(|&(c, a)| match c == a {
                    true => self.lines[c.row].text.to_string(),
                    false => self.slice(c.min(a), c.max(a)),
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        match self.sel() {
            Some((a, b)) => self.slice(a, b),
            None => format!("{}\n", self.lines[self.cur.row].text),
        }
    }

    pub fn clamp(&self, p: Pos) -> Pos {
        let row = p.row.min(self.lines.len() - 1);
        Pos::new(row, p.col.min(self.lines[row].len()))
    }

    pub fn move_to(&mut self, p: Pos, extend: bool) {
        self.cur = self.clamp(p);
        if !extend {
            self.anchor = self.cur;
        }
        self.goal = None;
        self.typing = false;
        self.marked = None;
    }

    pub fn left(&mut self, extend: bool) {
        if let (Some((a, _)), false) = (self.sel(), extend) {
            return self.move_to(a, false);
        }
        let p = if self.cur.col > 0 {
            Pos::new(self.cur.row, self.cur.col - 1)
        } else if self.cur.row > 0 {
            Pos::new(self.cur.row - 1, self.lines[self.cur.row - 1].len())
        } else {
            self.cur
        };
        self.move_to(p, extend);
    }

    pub fn right(&mut self, extend: bool) {
        if let (Some((_, b)), false) = (self.sel(), extend) {
            return self.move_to(b, false);
        }
        let p = if self.cur.col < self.lines[self.cur.row].len() {
            Pos::new(self.cur.row, self.cur.col + 1)
        } else if self.cur.row + 1 < self.lines.len() {
            Pos::new(self.cur.row + 1, 0)
        } else {
            self.cur
        };
        self.move_to(p, extend);
    }

    /// Moves `delta` rows (negative is up), keeping the display column.
    pub fn vertical(&mut self, delta: isize, extend: bool) {
        let goal = self
            .goal
            .unwrap_or_else(|| self.lines[self.cur.row].vcol(self.cur.col));
        let last = self.lines.len() - 1;
        // Count rows on screen, so folded ones are skipped.
        let screen = self.row_to_screen(self.cur.row) as isize + delta;
        let row = if screen < 0 {
            -1
        } else if screen as usize >= self.screen_len() {
            last as isize + 1
        } else {
            self.screen_to_row(screen as usize) as isize
        };
        let p = if row < 0 {
            Pos::new(0, 0)
        } else if row as usize > last {
            Pos::new(last, self.lines[last].len())
        } else {
            let row = row as usize;
            Pos::new(row, self.lines[row].col_at(goal as f32))
        };
        self.move_to(p, extend);
        self.goal = Some(goal);
    }

    // ---------- folding ----------

    /// Rows on screen: all rows less the folded-away ones.
    pub fn screen_len(&self) -> usize {
        self.lines.len() - self.folds.iter().map(|f| f.1 - f.0).sum::<usize>()
    }

    /// The row shown on screen row `i`.
    pub fn screen_to_row(&self, i: usize) -> usize {
        let mut r = i;
        for &(h, e) in &self.folds {
            if r > h {
                r += e - h;
            } else {
                break;
            }
        }
        r.min(self.lines.len() - 1)
    }

    /// The screen row of `row` (its fold's header when it is folded away).
    pub fn row_to_screen(&self, row: usize) -> usize {
        let mut s = row;
        for &(h, e) in &self.folds {
            if row > e {
                s -= e - h;
            } else if row > h {
                return h - self
                    .folds
                    .iter()
                    .take_while(|f| f.0 < h)
                    .map(|f| f.1 - f.0)
                    .sum::<usize>();
            }
        }
        s
    }

    pub fn folded_at(&self, row: usize) -> bool {
        self.folds.iter().any(|f| f.0 == row)
    }

    /// The word the caret is in or touching (letters, digits, _).
    pub fn word_here(&self) -> Option<String> {
        let chars: Vec<char> = self.lines[self.cur.row].text.chars().collect();
        let (mut a, mut z) = (self.cur.col.min(chars.len()), self.cur.col.min(chars.len()));
        while a > 0 && is_word(chars[a - 1]) {
            a -= 1;
        }
        while z < chars.len() && is_word(chars[z]) {
            z += 1;
        }
        (z > a).then(|| chars[a..z].iter().collect())
    }

    /// Whole-word uses of `word` on `rows`.
    pub fn word_hits(&self, word: &str, rows: Range<usize>) -> Vec<(Pos, Pos)> {
        let n = word.chars().count();
        let mut v = vec![];
        for r in rows.start..rows.end.min(self.lines.len()) {
            let t = &self.lines[r].text;
            let chars: Vec<char> = t.chars().collect();
            for (bi, _) in t.match_indices(word) {
                let c = t[..bi].chars().count();
                if (c == 0 || !is_word(chars[c - 1])) && chars.get(c + n).is_none_or(|&ch| !is_word(ch)) {
                    v.push((Pos::new(r, c), Pos::new(r, c + n)));
                }
            }
        }
        v
    }

    /// For each of `rows`, its brackets outside strings and comments (anything the
    /// highlighter coloured): (display byte, nesting depth).
    /// ponytail: counts from the top of the file on every paint; cache per edit if huge files lag.
    pub fn bracket_levels(&self, rows: Range<usize>) -> Vec<Vec<(usize, usize)>> {
        let mut depth = 0usize;
        let mut out = vec![];
        for r in 0..rows.end.min(self.lines.len()) {
            let l = &self.lines[r];
            let mut row = vec![];
            for (i, ch) in l.display.char_indices() {
                let open = matches!(ch, '(' | '[' | '{');
                if !(open || matches!(ch, ')' | ']' | '}')) || l.highlights.iter().any(|(h, _)| h.contains(&i)) {
                    continue;
                }
                if !open {
                    depth = depth.saturating_sub(1);
                }
                if r >= rows.start {
                    row.push((i, depth));
                }
                if open {
                    depth += 1;
                }
            }
            if r >= rows.start {
                out.push(row);
            }
        }
        out
    }

    /// Display columns of indentation on `row`; a blank row takes the next filled one's.
    pub fn indent_cols(&self, row: usize) -> usize {
        let lead = |r: usize| {
            let d = &self.lines[r].display;
            (!d.trim().is_empty()).then(|| d.chars().take_while(|c| *c == ' ').count())
        };
        (row..self.lines.len().min(row + 200)).find_map(lead).unwrap_or(0)
    }

    /// The rows that open the blocks `top` sits in, outermost first (at most `max`).
    pub fn scopes_above(&self, top: usize, max: usize) -> Vec<usize> {
        let Some(mut min) = (top..self.lines.len().min(top + 200)).find_map(|r| self.indent(r)) else { return vec![] };
        let mut v = vec![];
        for r in (top.saturating_sub(5000)..top).rev() {
            if min == 0 {
                break;
            }
            if let Some(i) = self.indent(r).filter(|&i| i < min) {
                v.push(r);
                min = i;
            }
        }
        v.reverse();
        let skip = v.len().saturating_sub(max);
        v.split_off(skip)
    }

    /// Ctrl+Shift+K: deletes the selected lines (or the caret's).
    pub fn delete_lines(&mut self) {
        let (r0, r1) = self.sel_rows();
        let col = self.cur.col;
        let (a, b) = if r1 + 1 < self.lines.len() {
            (Pos::new(r0, 0), Pos::new(r1 + 1, 0))
        } else if r0 > 0 {
            (Pos::new(r0 - 1, self.lines[r0 - 1].len()), Pos::new(r1, self.lines[r1].len()))
        } else {
            (Pos::new(0, 0), Pos::new(r1, self.lines[r1].len()))
        };
        self.replace(a, b, "", false);
        let row = r0.min(self.lines.len() - 1);
        self.move_to(Pos::new(row, col.min(self.lines[row].len())), false);
    }

    fn indent(&self, row: usize) -> Option<usize> {
        let t = &self.lines[row].text;
        (!t.trim().is_empty()).then(|| t.chars().take_while(|c| c.is_whitespace()).count())
    }

    /// The last row a fold at `row` would hide: the block indented deeper than it
    /// (trailing blank rows stay out). None if nothing is deeper.
    pub fn fold_end(&self, row: usize) -> Option<usize> {
        if self.lsp_folds.1 == self.edits
            && let Some(e) = self.lsp_folds.0.iter().filter(|f| f.0 == row && f.1 > row).map(|f| f.1).max()
        {
            return Some(e.min(self.lines.len() - 1));
        }
        let base = self.indent(row)?;
        let mut end = None;
        for r in row + 1..self.lines.len() {
            match self.indent(r) {
                Some(i) if i > base => end = Some(r),
                Some(_) => break,
                None => {}
            }
        }
        end
    }

    /// Folds the block at `row`, or the nearest enclosing one. False if there is none.
    pub fn fold(&mut self, row: usize) -> bool {
        let mut r = row;
        loop {
            if let Some(e) = self.fold_end(r).filter(|&e| e >= row) {
                // replaces folds inside it; inside an existing fold does nothing
                if self.folds.iter().any(|f| f.0 < r && r <= f.1) {
                    return false;
                }
                self.folds.retain(|f| !(r <= f.0 && f.1 <= e));
                let at = self.folds.partition_point(|f| f.0 < r);
                self.folds.insert(at, (r, e));
                if (r + 1..=e).contains(&self.cur.row) {
                    self.move_to(Pos::new(r, self.lines[r].len()), false);
                }
                return true;
            }
            if r == 0 {
                return false;
            }
            r -= 1;
        }
    }

    /// Opens the fold on (or hiding) `row`. False if there was none.
    pub fn unfold(&mut self, row: usize) -> bool {
        let n = self.folds.len();
        self.folds.retain(|f| !(f.0 <= row && row <= f.1));
        self.folds.len() != n
    }

    pub fn toggle_fold(&mut self, row: usize) {
        if !self.unfold(row) {
            self.fold(row);
        }
    }

    /// Folds every top-level block.
    pub fn fold_all(&mut self) {
        self.folds.clear();
        let mut r = 0;
        while r < self.lines.len() {
            match self.fold_end(r) {
                Some(e) => {
                    self.folds.push((r, e));
                    r = e + 1;
                }
                None => r += 1,
            }
        }
        let row = self.screen_to_row(self.row_to_screen(self.cur.row));
        if row != self.cur.row {
            self.move_to(Pos::new(row, self.lines[row].len()), false);
        }
    }

    /// Opens any fold that hides the caret (after a jump or a search).
    pub fn unfold_caret(&mut self) {
        let row = self.cur.row;
        self.folds.retain(|f| !(f.0 < row && row <= f.1));
    }

    /// First non-blank column, or column 0 if already there.
    pub fn home(&mut self, extend: bool) {
        let t = &self.lines[self.cur.row].text;
        let indent = t.chars().take_while(|c| c.is_whitespace()).count();
        let col = if self.cur.col == indent { 0 } else { indent };
        self.move_to(Pos::new(self.cur.row, col), extend);
    }

    pub fn end(&mut self, extend: bool) {
        self.move_to(
            Pos::new(self.cur.row, self.lines[self.cur.row].len()),
            extend,
        );
    }

    pub fn doc_edge(&mut self, end: bool, extend: bool) {
        let p = if end {
            Pos::new(self.lines.len() - 1, usize::MAX)
        } else {
            Pos::default()
        };
        self.move_to(p, extend);
    }

    fn word_end(&self, p: Pos, forward: bool) -> Pos {
        let chars: Vec<char> = self.lines[p.row].text.chars().collect();
        let mut i = p.col;
        if forward {
            if i == chars.len() {
                return if p.row + 1 < self.lines.len() {
                    Pos::new(p.row + 1, 0)
                } else {
                    p
                };
            }
            while i < chars.len() && class(chars[i]) == Class::Space {
                i += 1;
            }
            if let Some(&c) = chars.get(i) {
                while i < chars.len() && class(chars[i]) == class(c) {
                    i += 1;
                }
            }
        } else {
            if i == 0 {
                return if p.row > 0 {
                    Pos::new(p.row - 1, self.lines[p.row - 1].len())
                } else {
                    p
                };
            }
            while i > 0 && class(chars[i - 1]) == Class::Space {
                i -= 1;
            }
            if i > 0 {
                let c = class(chars[i - 1]);
                while i > 0 && class(chars[i - 1]) == c {
                    i -= 1;
                }
            }
        }
        Pos::new(p.row, i)
    }

    pub fn word(&mut self, forward: bool, extend: bool) {
        let p = self.word_end(self.cur, forward);
        self.move_to(p, extend);
    }

    /// Selects the run of word, space or punctuation characters at `p`.
    pub fn select_word(&mut self, p: Pos) {
        let p = self.clamp(p);
        let chars: Vec<char> = self.lines[p.row].text.chars().collect();
        let Some(&c) = chars
            .get(p.col)
            .or(p.col.checked_sub(1).and_then(|i| chars.get(i)))
        else {
            return self.move_to(p, false);
        };
        let k = class(c);
        let mut a = p.col.min(chars.len() - 1);
        while a > 0 && class(chars[a - 1]) == k {
            a -= 1;
        }
        let mut b = a;
        while b < chars.len() && class(chars[b]) == k {
            b += 1;
        }
        self.move_to(Pos::new(p.row, a), false);
        self.move_to(Pos::new(p.row, b), true);
    }

    // ---------- multiple carets ----------

    /// Runs `f` once per caret, bottom one first, as one undo step; `f` also gets the
    /// caret's place counted from the top. Carets that meet become one.
    pub fn each_i(&mut self, mut f: impl FnMut(&mut Buffer, usize)) {
        if self.extra.is_empty() {
            return f(self, 0);
        }
        let primary = (self.cur, self.anchor);
        let mut carets: Vec<(Pos, Pos)> =
            std::iter::once(primary).chain(self.extra.drain(..)).collect();
        carets.sort_by_key(|c| std::cmp::Reverse(c.0.max(c.1)));
        let n = carets.len();
        let mut done: Vec<(Pos, Pos, bool)> = vec![];
        self.in_each = true;
        for (k, (c, a)) in carets.into_iter().enumerate() {
            self.cur = self.clamp(c);
            self.anchor = self.clamp(a);
            self.goal = None;
            self.log.clear();
            f(self, n - 1 - k);
            self.no_snapshot = true;
            for &(ea, eb, end) in &self.log {
                for d in &mut done {
                    d.0 = shift(d.0, ea, eb, end);
                    d.1 = shift(d.1, ea, eb, end);
                }
            }
            done.push((self.cur, self.anchor, (c, a) == primary));
        }
        self.in_each = false;
        self.no_snapshot = false;
        self.log.clear();
        let main = done.iter().position(|d| d.2).unwrap_or(0);
        let (c, a, _) = done.remove(main);
        self.cur = c;
        self.anchor = a;
        let mut seen = vec![c];
        self.extra = done
            .into_iter()
            .filter(|d| {
                let fresh = !seen.contains(&d.0);
                seen.push(d.0);
                fresh
            })
            .map(|d| (d.0, d.1))
            .collect();
    }

    pub fn each(&mut self, mut f: impl FnMut(&mut Buffer)) {
        self.each_i(|b, _| f(b));
    }

    /// Pastes at every caret: one line each when the text has a line per caret.
    pub fn paste_multi(&mut self, s: &str) {
        let lines: Vec<&str> = s.split('\n').collect();
        let spread = !self.extra.is_empty() && lines.len() == self.extra.len() + 1;
        self.each_i(|b, i| b.paste(if spread { lines[i] } else { s }));
    }

    /// Adds a caret at `p` (Alt click); the old one stays.
    pub fn add_caret(&mut self, p: Pos) {
        let p = self.clamp(p);
        if p == self.cur || self.extra.iter().any(|e| e.0 == p) {
            return;
        }
        self.extra.push((self.cur, self.anchor));
        self.cur = p;
        self.anchor = p;
    }

    /// A new caret one line above the top caret, or below the bottom one.
    pub fn add_caret_vertical(&mut self, down: bool) {
        let rows = std::iter::once(self.cur).chain(self.extra.iter().map(|e| e.0));
        let edge = if down { rows.max() } else { rows.min() }.unwrap_or(self.cur);
        let row = if down {
            edge.row + 1
        } else {
            match edge.row.checked_sub(1) {
                Some(r) => r,
                None => return,
            }
        };
        if row >= self.lines.len() {
            return;
        }
        let v = self.lines[self.cur.row].vcol(self.cur.col);
        let col = self.lines[row].col_at(v as f32);
        self.add_caret(Pos::new(row, col));
    }

    /// Ctrl D: selects the word at the caret, then each press adds the next place the
    /// selected text appears (after the last caret, wrapping) as another caret.
    pub fn add_next_occurrence(&mut self) {
        let Some((a, b)) = self.sel() else {
            return self.select_word(self.cur);
        };
        let needle = self.slice(a, b);
        if needle.is_empty() {
            return;
        }
        let all = self.find_all(&needle, true);
        let last = std::iter::once(self.cur.max(self.anchor))
            .chain(self.extra.iter().map(|e| e.0.max(e.1)))
            .max()
            .unwrap_or(b);
        let taken = |m: &(Pos, Pos)| {
            (self.cur.min(self.anchor), self.cur.max(self.anchor)) == *m
                || self.extra.iter().any(|e| (e.0.min(e.1), e.0.max(e.1)) == *m)
        };
        let next = all
            .iter()
            .find(|m| m.0 >= last && !taken(m))
            .or_else(|| all.iter().find(|m| !taken(m)));
        if let Some(&(s, e)) = next {
            self.extra.push((self.cur, self.anchor));
            self.anchor = s;
            self.cur = e;
        }
    }

    /// Ctrl Shift L: a caret on every place the selection (or word) appears.
    pub fn select_all_occurrences(&mut self) {
        if self.sel().is_none() {
            self.select_word(self.cur);
        }
        let Some((a, b)) = self.sel() else {
            return;
        };
        let needle = self.slice(a, b);
        if needle.is_empty() {
            return;
        }
        self.extra = self
            .find_all(&needle, true)
            .into_iter()
            .filter(|m| *m != (a, b))
            .map(|(s, e)| (e, s))
            .collect();
    }

    /// First and last row the selection covers; a selection ending at column 0
    /// leaves that last row out.
    fn sel_rows(&self) -> (usize, usize) {
        match self.sel() {
            Some((a, b)) if b.row > a.row && b.col == 0 => (a.row, b.row - 1),
            Some((a, b)) => (a.row, b.row),
            None => (self.cur.row, self.cur.row),
        }
    }

    /// Puts the caret and anchor back after a line edit, `dr` rows away.
    fn caret_back(&mut self, cur: Pos, anchor: Pos, dr: isize) {
        let fix = |b: &Self, p: Pos| {
            let row = (p.row as isize + dr).clamp(0, b.lines.len() as isize - 1) as usize;
            Pos::new(row, p.col.min(b.lines[row].len()))
        };
        self.cur = fix(self, cur);
        self.anchor = fix(self, anchor);
        self.extra.clear();
    }

    /// Alt+Up/Down moves the selected lines; with `copy` (Shift+Alt) it copies them
    /// above or below instead.
    pub fn move_lines(&mut self, down: bool, copy: bool) {
        let (r0, r1) = self.sel_rows();
        let text: Vec<String> = self.lines[r0..=r1].iter().map(|l| l.text.to_string()).collect();
        let text = text.join("\n");
        let n = (r1 - r0 + 1) as isize;
        let (cur, anchor) = (self.cur, self.anchor);
        let end = |b: &Self, r: usize| Pos::new(r, b.lines[r].len());
        if copy {
            let e = end(self, r1);
            self.replace(e, e, &format!("\n{text}"), false);
            self.caret_back(cur, anchor, if down { n } else { 0 });
        } else if down {
            if r1 + 1 >= self.lines.len() {
                return;
            }
            let next = self.lines[r1 + 1].text.to_string();
            self.replace(Pos::new(r0, 0), end(self, r1 + 1), &format!("{next}\n{text}"), false);
            self.caret_back(cur, anchor, 1);
        } else {
            if r0 == 0 {
                return;
            }
            let prev = self.lines[r0 - 1].text.to_string();
            self.replace(Pos::new(r0 - 1, 0), end(self, r1), &format!("{text}\n{prev}"), false);
            self.caret_back(cur, anchor, -1);
        }
    }

    /// Ctrl+D in VS Code terms: the selection again right after it, or the line
    /// copied below when nothing is selected.
    pub fn duplicate(&mut self) {
        match self.sel() {
            Some((_, b)) => {
                let t = self.copy_text();
                self.replace(b, b, &t, false);
                let end = self.cur;
                self.select(b, end);
            }
            None => self.move_lines(true, true),
        }
    }

    /// Ctrl+/: comments the selected lines out with `token` (like "//"), or back
    /// in when every non-blank one already starts with it.
    pub fn toggle_comment(&mut self, token: &str) {
        let (r0, r1) = self.sel_rows();
        let rows: Vec<String> = self.lines[r0..=r1].iter().map(|l| l.text.to_string()).collect();
        let filled: Vec<&String> = rows.iter().filter(|t| !t.trim().is_empty()).collect();
        if filled.is_empty() {
            return;
        }
        let off = filled.iter().all(|t| t.trim_start().starts_with(token));
        let indent = filled
            .iter()
            .map(|t| t.len() - t.trim_start().len())
            .min()
            .unwrap_or(0);
        let out: Vec<String> = rows
            .iter()
            .map(|t| {
                if t.trim().is_empty() {
                    t.clone()
                } else if off {
                    let at = t.len() - t.trim_start().len();
                    let rest = &t[at + token.len()..];
                    format!("{}{}", &t[..at], rest.strip_prefix(' ').unwrap_or(rest))
                } else {
                    format!("{}{token} {}", &t[..indent], &t[indent..])
                }
            })
            .collect();
        let (cur, anchor) = (self.cur, self.anchor);
        let e = Pos::new(r1, self.lines[r1].len());
        self.replace(Pos::new(r0, 0), e, &out.join("\n"), false);
        let d = token.chars().count() + 1;
        let shift = |p: Pos| {
            if off {
                Pos::new(p.row, p.col.saturating_sub(d))
            } else {
                Pos::new(p.row, p.col + d)
            }
        };
        self.caret_back(shift(cur), shift(anchor), 0);
    }

    pub fn select_all(&mut self) {
        self.move_to(Pos::default(), false);
        self.doc_edge(true, true);
    }

    // ---------- edits ----------

    fn snapshot(&self) -> Snap {
        Snap {
            lines: self.lines.iter().map(|l| l.text.clone()).collect(),
            cur: self.cur,
            anchor: self.anchor,
            id: self.id,
        }
    }

    fn restore(&mut self, s: Snap) {
        self.folds.clear();
        self.extra.clear();
        self.lines = s.lines.into_iter().map(Line::new).collect();
        self.rehighlight();
        self.cur = s.cur;
        self.anchor = s.anchor;
        self.id = s.id;
        self.edits += 1;
        self.goal = None;
        self.typing = false;
        self.marked = None;
    }

    /// Replaces `a..b` with `s`, leaving the cursor after the new text.
    fn replace(&mut self, a: Pos, b: Pos, s: &str, typing: bool) {
        if self.readonly {
            return;
        }
        if !(typing && self.typing) && !self.no_snapshot {
            let snap = self.snapshot();
            self.undo.push(snap);
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        let head = &self.lines[a.row].text;
        let head = head[..byte(head, a.col)].to_string();
        let tail = &self.lines[b.row].text;
        let tail = tail[byte(tail, b.col)..].to_string();
        let mut parts: Vec<String> = s.split('\n').map(String::from).collect();
        // Folds before the edit stay, ones after it move, ones it touches open.
        let delta = parts.len() as isize - (b.row - a.row + 1) as isize;
        if delta != 0 || a.row != b.row {
            self.shifts.push((a.row, b.row, delta));
            self.folds.retain_mut(|f| {
                if f.1 < a.row {
                    true
                } else if f.0 > b.row {
                    f.0 = (f.0 as isize + delta) as usize;
                    f.1 = (f.1 as isize + delta) as usize;
                    true
                } else {
                    false
                }
            });
        }
        parts[0].insert_str(0, &head);
        let last = parts.len() - 1;
        let end = Pos::new(a.row + last, parts[last].chars().count());
        parts[last].push_str(&tail);
        self.lines.splice(
            a.row..=b.row,
            parts.into_iter().map(|p| Line::new(p.into())),
        );
        self.rehighlight();
        if self.in_each {
            self.log.push((a, b, end));
        }
        self.cur = end;
        self.anchor = end;
        self.goal = None;
        self.typing = typing;
        self.marked = None;
        self.id = self.next_id;
        self.next_id += 1;
        self.edits += 1;
    }

    fn replace_sel(&mut self, s: &str, typing: bool) {
        let (a, b) = self.sel().unwrap_or((self.cur, self.cur));
        self.replace(a, b, s, typing);
    }

    // ---------- input methods (offsets are UTF-16, over the whole text, newline = 1) ----------

    pub fn offset16(&self, p: Pos) -> usize {
        let p = self.clamp(p);
        let before: usize = self.lines[..p.row]
            .iter()
            .map(|l| l.text.encode_utf16().count() + 1)
            .sum();
        before
            + self.lines[p.row]
                .text
                .chars()
                .take(p.col)
                .map(char::len_utf16)
                .sum::<usize>()
    }

    pub fn pos16(&self, mut off: usize) -> Pos {
        for (row, l) in self.lines.iter().enumerate() {
            let mut col = 0;
            for c in l.text.chars() {
                if off < c.len_utf16() {
                    return Pos::new(row, col);
                }
                off -= c.len_utf16();
                col += 1;
            }
            if off == 0 || row + 1 == self.lines.len() {
                return Pos::new(row, col);
            }
            off -= 1; // the newline
        }
        unreachable!()
    }

    pub fn text16(&self, r: Range<usize>) -> String {
        let (a, b) = (self.pos16(r.start), self.pos16(r.end));
        if a < b {
            self.slice(a, b)
        } else {
            String::new()
        }
    }

    /// Text from the keyboard or an input method. Replaces `range` (UTF-16), else the
    /// text being composed, else the selection. With `mark`, the new text stays marked
    /// as still composing and `select` (UTF-16, inside the new text) places the cursor.
    pub fn input(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        mark: bool,
        select: Option<Range<usize>>,
    ) {
        if self.readonly {
            return;
        }
        let (a, b) = match (range, self.marked) {
            (Some(r), _) => (self.pos16(r.start), self.pos16(r.end)),
            (None, Some(m)) => m,
            (None, None) => self.sel().unwrap_or((self.cur, self.cur)),
        };
        let (a, b) = (a.min(b), a.max(b));
        let plain = !mark
            && self.marked.is_none()
            && Some((a, b)) == self.sel().or(Some((self.cur, self.cur)));
        if plain && self.type_pair(text) {
            return;
        }
        self.replace(a, b, text, true);
        if mark && !text.is_empty() {
            self.marked = Some((a, self.cur));
            if let Some(r) = select {
                let base = self.offset16(a);
                self.cur = self.pos16(base + r.end);
                self.anchor = self.pos16(base + r.start);
            }
        }
    }

    pub fn paste(&mut self, s: &str) {
        self.replace_sel(s, false);
    }

    /// Cuts the selection, or the whole current line when nothing is selected.
    pub fn cut(&mut self) {
        let (a, b) = match self.sel() {
            Some(r) => r,
            None if self.cur.row + 1 < self.lines.len() => {
                (Pos::new(self.cur.row, 0), Pos::new(self.cur.row + 1, 0))
            }
            None if self.cur.row > 0 => {
                let r = self.cur.row;
                (
                    Pos::new(r - 1, self.lines[r - 1].len()),
                    Pos::new(r, self.lines[r].len()),
                )
            }
            None => (Pos::new(0, 0), Pos::new(0, self.lines[0].len())),
        };
        self.replace(a, b, "", false);
    }

    /// Enter: a new line that keeps the current indentation.
    /// Enter keeps the line's indent, one step deeper after an opening bracket or a
    /// colon; between a bracket pair the closer goes to its own line below.
    pub fn newline(&mut self) {
        let (a, b) = self.sel().unwrap_or((self.cur, self.cur));
        let line: Vec<char> = self.lines[a.row].text.chars().collect();
        let indent: String = line.iter().take(a.col).take_while(|c| **c == ' ' || **c == '\t').collect();
        let before = line[..a.col.min(line.len())].iter().rev().find(|c| !c.is_whitespace()).copied();
        let after = self.char_at(b);
        let unit = if indent.contains('\t') { "\t".to_string() } else { " ".repeat(tab()) };
        let deeper = matches!(before, Some('{' | '[' | '(' | ':'));
        let pair = matches!((before, after), (Some('{'), Some('}')) | (Some('['), Some(']')) | (Some('('), Some(')')));
        if pair {
            self.replace_sel(&format!("\n{indent}{unit}\n{indent}"), false);
            self.cur = Pos::new(a.row + 1, (indent.chars().count() + unit.chars().count()).min(self.lines[a.row + 1].len()));
            self.anchor = self.cur;
        } else if deeper {
            self.replace_sel(&format!("\n{indent}{unit}"), false);
        } else {
            self.replace_sel(&format!("\n{indent}"), false);
        }
    }

    /// Tab: spaces at the caret, or with lines selected (or `out`, Shift+Tab) the
    /// lines go one step in or out.
    pub fn tab_key(&mut self, out: bool) {
        if !out && !self.sel().is_some_and(|(a, b)| a.row != b.row) {
            return self.tab();
        }
        let (r0, r1) = self.sel_rows();
        let mut moved = vec![];
        let out_rows: Vec<String> = self.lines[r0..=r1]
            .iter()
            .map(|l| {
                let t = l.text.to_string();
                if out {
                    let n = if t.starts_with('\t') { 1 } else { t.chars().take(tab()).take_while(|c| *c == ' ').count() };
                    moved.push(-(n as isize));
                    t[n..].to_string()
                } else if t.trim().is_empty() {
                    moved.push(0);
                    t
                } else {
                    moved.push(tab() as isize);
                    format!("{}{t}", " ".repeat(tab()))
                }
            })
            .collect();
        if moved.iter().all(|&m| m == 0) {
            return;
        }
        let (cur, anchor) = (self.cur, self.anchor);
        let e = Pos::new(r1, self.lines[r1].len());
        self.replace(Pos::new(r0, 0), e, &out_rows.join("\n"), false);
        let shift = |p: Pos| match p.row.checked_sub(r0).and_then(|i| moved.get(i)) {
            Some(&m) => Pos::new(p.row, (p.col as isize + m).max(0) as usize),
            None => p,
        };
        self.caret_back(shift(cur), shift(anchor), 0);
    }

    pub fn tab(&mut self) {
        let v = self.lines[self.cur.row].vcol(self.cur.col);
        self.replace_sel(&" ".repeat(tab() - v % tab()), true);
    }

    fn char_at(&self, p: Pos) -> Option<char> {
        self.lines.get(p.row)?.text.chars().nth(p.col)
    }

    /// One typed character with bracket help: an opener adds its closer (or wraps the
    /// selection), a closer already next to the caret is stepped over. True if done here.
    fn type_pair(&mut self, text: &str) -> bool {
        let mut it = text.chars();
        let (Some(ch), None) = (it.next(), it.next()) else {
            return false;
        };
        if !AUTO_CLOSE.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        let next = self.char_at(self.cur);
        let prev = self
            .cur
            .col
            .checked_sub(1)
            .and_then(|c| self.char_at(Pos::new(self.cur.row, c)));
        if self.sel().is_none() && next == Some(ch) && PAIRS.iter().any(|p| p.1 == ch) {
            self.right(false);
            return true;
        }
        let Some(&(open, close)) = PAIRS.iter().find(|p| p.0 == ch) else {
            return false;
        };
        if let Some((a, b)) = self.sel() {
            let inner = self.slice(a, b);
            self.replace(a, b, &format!("{open}{inner}{close}"), false);
            self.anchor = Pos::new(a.row, a.col + 1);
            self.cur = Pos::new(b.row, b.col + (a.row == b.row) as usize);
            return true;
        }
        let quote = open == close;
        let free_after = next.is_none_or(|c| c.is_whitespace() || ")]}>,;:".contains(c));
        let free_before =
            !quote || prev.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == open));
        if !(free_after && free_before) {
            return false;
        }
        let at = self.cur;
        self.replace(at, at, &format!("{open}{close}"), true);
        self.cur = Pos::new(at.row, at.col + 1);
        self.anchor = self.cur;
        true
    }

    /// The bracket at or just before the caret and its partner, if both are found.
    // ponytail: counts brackets without knowing strings or comments, within 5000 lines.
    pub fn matching_bracket(&self) -> Option<(Pos, Pos)> {
        let opens = "([{";
        let closes = ")]}";
        let here = [
            self.cur,
            Pos::new(self.cur.row, self.cur.col.wrapping_sub(1)),
        ];
        let (at, ch) = here.into_iter().find_map(|p| {
            let c = self.char_at(p)?;
            (opens.contains(c) || closes.contains(c)).then_some((p, c))
        })?;
        let forward = opens.contains(ch);
        let (o, c) = if forward {
            let i = opens.find(ch)?;
            (ch, closes.as_bytes()[i] as char)
        } else {
            let i = closes.find(ch)?;
            (opens.as_bytes()[i] as char, ch)
        };
        let mut depth = 0i32;
        let rows: Box<dyn Iterator<Item = usize>> = if forward {
            Box::new(at.row..self.lines.len().min(at.row + 5000))
        } else {
            Box::new((at.row.saturating_sub(5000)..=at.row).rev())
        };
        for r in rows {
            let chars: Vec<char> = self.lines[r].text.chars().collect();
            let cols: Box<dyn Iterator<Item = usize>> = match (forward, r == at.row) {
                (true, true) => Box::new(at.col..chars.len()),
                (true, false) => Box::new(0..chars.len()),
                (false, true) => Box::new((0..=at.col.min(chars.len().saturating_sub(1))).rev()),
                (false, false) => Box::new((0..chars.len()).rev()),
            };
            for col in cols {
                let x = chars[col];
                if x == o {
                    depth += if forward { 1 } else { -1 };
                } else if x == c {
                    depth += if forward { -1 } else { 1 };
                }
                if depth == 0 {
                    return Some((at, Pos::new(r, col)));
                }
            }
        }
        None
    }

    pub fn backspace(&mut self, word: bool) {
        if !word
            && self.sel().is_none()
            && AUTO_CLOSE.load(std::sync::atomic::Ordering::Relaxed)
            && self.cur.col > 0
        {
            // ( | ) : one backspace removes the empty pair
            let prev = self.char_at(Pos::new(self.cur.row, self.cur.col - 1));
            let next = self.char_at(self.cur);
            if PAIRS
                .iter()
                .any(|&(o, c)| Some(o) == prev && Some(c) == next)
            {
                let (a, b) = (
                    Pos::new(self.cur.row, self.cur.col - 1),
                    Pos::new(self.cur.row, self.cur.col + 1),
                );
                self.replace(a, b, "", false);
                return;
            }
        }
        if self.sel().is_none() {
            let to = if word {
                self.word_end(self.cur, false)
            } else {
                self.left_of(self.cur)
            };
            self.anchor = to;
        }
        self.replace_sel("", false);
    }

    pub fn delete(&mut self, word: bool) {
        if self.sel().is_none() {
            let to = if word {
                self.word_end(self.cur, true)
            } else {
                self.right_of(self.cur)
            };
            self.anchor = to;
        }
        self.replace_sel("", false);
    }

    fn left_of(&self, p: Pos) -> Pos {
        match (p.col, p.row) {
            (0, 0) => p,
            (0, r) => Pos::new(r - 1, self.lines[r - 1].len()),
            (c, r) => Pos::new(r, c - 1),
        }
    }

    fn right_of(&self, p: Pos) -> Pos {
        if p.col < self.lines[p.row].len() {
            Pos::new(p.row, p.col + 1)
        } else if p.row + 1 < self.lines.len() {
            Pos::new(p.row + 1, 0)
        } else {
            p
        }
    }

    // ---------- find and replace ----------

    /// Every match of `q` on a single line, in order, as (start, end) char positions.
    pub fn find_all(&self, q: &str, case: bool) -> Vec<(Pos, Pos)> {
        let needle: Vec<char> = q.chars().collect();
        if needle.is_empty() {
            return vec![];
        }
        let same = |a: char, b: char| a == b || (!case && a.to_lowercase().eq(b.to_lowercase()));
        let mut out = vec![];
        for (row, l) in self.lines.iter().enumerate() {
            let hay: Vec<char> = l.text.chars().collect();
            let mut i = 0;
            while i + needle.len() <= hay.len() {
                if needle.iter().zip(&hay[i..]).all(|(&a, &b)| same(a, b)) {
                    out.push((Pos::new(row, i), Pos::new(row, i + needle.len())));
                    i += needle.len();
                } else {
                    i += 1;
                }
            }
        }
        out
    }

    /// Selects `a..b` with the cursor at the end.
    pub fn select(&mut self, a: Pos, b: Pos) {
        self.move_to(a, false);
        self.move_to(b, true);
    }

    /// Replaces the selection with `s` as its own undo step, selecting nothing after.
    pub fn replace_selection(&mut self, s: &str) {
        self.replace_sel(s, false);
    }

    /// Matches of `re`, line by line (empty matches skipped).
    pub fn find_re(&self, re: &regex::Regex) -> Vec<(Pos, Pos)> {
        let mut out = vec![];
        for (row, l) in self.lines.iter().enumerate() {
            for m in re.find_iter(&l.text).filter(|m| !m.is_empty()) {
                let a = l.text[..m.start()].chars().count();
                out.push((Pos::new(row, a), Pos::new(row, a + m.as_str().chars().count())));
            }
        }
        out
    }

    /// Replaces every match of `re` with `with` ($1 groups when `expand`) in one undo step.
    /// Returns how many.
    pub fn replace_all(&mut self, re: &regex::Regex, with: &str, expand: bool) -> usize {
        if self.readonly {
            return 0;
        }
        let text: String = self.lines.iter().map(|l| &*l.text).collect::<Vec<_>>().join("\n");
        let (new, n) = replace_lines(&text, re, with, expand);
        if n == 0 {
            return 0;
        }
        let keep = self.cur;
        let last = self.lines.len() - 1;
        let end = Pos::new(last, self.lines[last].len());
        self.replace(Pos::default(), end, &new, false);
        self.move_to(keep, false);
        n
    }

    /// Before a save: drops trailing spaces (not on the caret's row, so typing is not
    /// disturbed) and makes sure the file ends with a newline. One undo step.
    pub fn tidy(&mut self, trim: bool, final_newline: bool) {
        if self.readonly {
            return;
        }
        if final_newline {
            self.final_newline = true;
        }
        if !trim {
            return;
        }
        let rows: Vec<usize> = (0..self.lines.len())
            .filter(|&r| r != self.cur.row && self.lines[r].text.ends_with([' ', '\t']))
            .collect();
        if rows.is_empty() {
            return;
        }
        let keep = (self.cur, self.anchor);
        let mut lines: Vec<String> = self.lines.iter().map(|l| l.text.to_string()).collect();
        for r in rows {
            let n = lines[r].trim_end_matches([' ', '\t']).len();
            lines[r].truncate(n);
        }
        let last = self.lines.len() - 1;
        let end = Pos::new(last, self.lines[last].len());
        self.replace(Pos::default(), end, &lines.join("\n"), false);
        self.move_to(keep.1, false);
        self.move_to(keep.0, true);
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            let now = self.snapshot();
            self.redo.push(now);
            self.restore(s);
        }
    }

    pub fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            let now = self.snapshot();
            self.undo.push(now);
            self.restore(s);
        }
    }
}

/// A file's text and its encoding: a BOM says UTF-8 or UTF-16, else UTF-8 when it is
/// valid, else Latin-1. None for binary (a NUL byte outside UTF-16).
pub fn decode(bytes: &[u8]) -> Option<(String, &'static str)> {
    let utf16 = |b: &[u8], le: bool| {
        let units: Vec<u16> = b.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    Some(match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => (String::from_utf8_lossy(rest).into_owned(), "UTF-8 BOM"),
        [0xFF, 0xFE, rest @ ..] => (utf16(rest, true), "UTF-16 LE"),
        [0xFE, 0xFF, rest @ ..] => (utf16(rest, false), "UTF-16 BE"),
        _ if bytes.contains(&0) => return None,
        _ => match std::str::from_utf8(bytes) {
            Ok(t) => (t.to_string(), "UTF-8"),
            Err(_) => (bytes.iter().map(|&b| b as char).collect(), "Latin-1"),
        },
    })
}

/// A search pattern: the text as typed, or a regex; optionally whole words only.
/// None for empty text, a bad regex, or one that matches nothing at all ("x*").
pub fn pattern(q: &str, case: bool, word: bool, re: bool) -> Option<regex::Regex> {
    if q.is_empty() {
        return None;
    }
    let p = if re { q.to_string() } else { regex::escape(q) };
    let p = if word { format!(r"\b(?:{p})\b") } else { p };
    regex::RegexBuilder::new(&p).case_insensitive(!case).build().ok().filter(|r| !r.is_match(""))
}

/// `text` with every match of `re` replaced, line by line (line endings kept), and how many.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub fn replace_lines(text: &str, re: &regex::Regex, with: &str, expand: bool) -> (String, usize) {
    let (mut out, mut n) = (String::with_capacity(text.len()), 0);
    for part in text.split_inclusive('\n') {
        let body = part.strip_suffix('\n').map_or(part, |b| b.strip_suffix('\r').unwrap_or(b));
        n += re.find_iter(body).count();
        if expand {
            out += &re.replace_all(body, with);
        } else {
            out += &re.replace_all(body, regex::NoExpand(with));
        }
        out += &part[body.len()..];
    }
    (out, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_indents_lines_and_enter_follows_brackets() {
        let mut b = Buffer::from_text("a\n  b\nc", None);
        b.select_all();
        b.tab_key(false);
        assert_eq!(b.text(), format!("{0}a\n{0}  b\n{0}c", " ".repeat(tab())));
        b.tab_key(true);
        b.tab_key(true);
        assert_eq!(b.text(), "a\nb\nc");
        let mut b = Buffer::from_text("  if (x) {}", None);
        b.move_to(Pos::new(0, 10), false);
        b.newline();
        assert_eq!(b.text(), format!("  if (x) {{\n  {}\n  }}", " ".repeat(tab())));
        assert_eq!(b.cur, Pos::new(1, 2 + tab()));
        let mut b = Buffer::from_text("x = 1", None);
        b.doc_edge(true, false);
        b.newline();
        assert_eq!(b.text(), "x = 1\n");
    }

    #[test]
    fn encodings_round_trip() {
        for bytes in [b"caf\xe9\n".to_vec(), b"\xEF\xBB\xBFhi\n".to_vec(), vec![0xFF, 0xFE, b'h', 0, b'i', 0], "\u{e9}t\u{e9}".as_bytes().to_vec()] {
            let (t, enc) = decode(&bytes).unwrap();
            let b = Buffer { encoding: enc, ..Buffer::from_text(&t, None) };
            assert_eq!(b.encoded(), bytes, "{enc}");
        }
        assert_eq!(decode(b"caf\xe9").unwrap(), ("caf\u{e9}".into(), "Latin-1"));
        assert!(decode(b"a\0b").is_none());
    }

    #[test]
    fn patterns_words_and_regex() {
        let b = buf("cat category cat.");
        assert_eq!(b.find_re(&pattern("cat", true, true, false).unwrap()).len(), 2);
        assert_eq!(b.find_re(&pattern("c.t", true, false, false).unwrap()).len(), 0);
        assert_eq!(b.find_re(&pattern("c[a]t", true, false, true).unwrap()).len(), 3);
        assert!(pattern("(", true, false, true).is_none() && pattern("x*", true, false, true).is_none());
        let re = pattern(r"(\w+)=(\w+)", true, false, true).unwrap();
        assert_eq!(replace_lines("a=b\r\nc=d\n", &re, "$2=$1", true), ("b=a\r\nd=c\n".into(), 2));
        assert_eq!(replace_lines("a=b", &re, "$2", false).0, "$2");
    }

    #[test]
    fn words_brackets_scopes_and_delete_line() {
        let mut b = Buffer::from_text("fn main() {\n    let a = (1);\n    let ab = a;\n}\n", None);
        b.cur = Pos::new(1, 8);
        assert_eq!(b.word_here().as_deref(), Some("a"));
        assert_eq!(b.word_hits("a", 0..4), vec![(Pos::new(1, 8), Pos::new(1, 9)), (Pos::new(2, 13), Pos::new(2, 14))]);
        let lv = b.bracket_levels(1..2);
        assert_eq!(lv[0], vec![(12, 1), (14, 1)]);
        assert_eq!(b.scopes_above(2, 4), vec![0]);
        assert_eq!(b.indent_cols(1), 4);
        b.cur = Pos::new(1, 3);
        b.anchor = b.cur;
        b.delete_lines();
        assert_eq!(b.lines.len(), 3);
        assert_eq!(b.lines[1].text.as_ref(), "    let ab = a;");
    }

    #[test]
    fn conflicts_resolve() {
        let t = "a\n<<<<<<< HEAD\nmine\n=======\ntheirs\n>>>>>>> b\nz";
        let mut b = Buffer::from_text(t, None);
        assert_eq!(b.conflicts(), vec![(1, 3, 3, 5)]);
        b.resolve(1, 2);
        assert_eq!(b.text(), "a\nmine\ntheirs\nz");
        let mut b = Buffer::from_text(t, None);
        b.resolve(1, 1);
        assert_eq!(b.text(), "a\ntheirs\nz");
        assert!(b.conflicts().is_empty());
    }

    fn buf(t: &str) -> Buffer {
        Buffer::from_text(t, None)
    }

    #[test]
    fn tidy_trims_other_rows_and_adds_a_newline() {
        let mut b = buf("a  
b	
c ");
        b.move_to(Pos::new(2, 2), false);
        b.tidy(true, true);
        assert_eq!(b.text(), "a
b
c 
");
        b.undo();
        assert_eq!(b.lines[0].text.as_ref(), "a  ");
    }

    #[test]
    fn long_lines_wrap_after_spaces() {
        let x = |i: usize| i as f32;
        assert_eq!(wrap_starts("short", &x, 10., 0.), vec![0]);
        assert_eq!(wrap_starts("", &x, 10., 0.), vec![0]);
        assert_eq!(wrap_starts("aaaa bbbb cccc", &x, 10., 0.), vec![0, 10]);
        assert_eq!(wrap_starts("abcdefghijklmnop", &x, 5., 0.), vec![0, 5, 10, 15]);
        assert_eq!(wrap_starts("abcdefghij", &x, 10., 0.), vec![0]); // exactly fits
        assert_eq!(wrap_starts("ab", &x, 0.5, 0.), vec![0, 1]); // never stuck
        assert_eq!(wrap_starts("abcdefghijkl", &x, 6., 2.), vec![0, 6, 10]); // later rows indented
    }

    #[test]
    fn several_carets_type_delete_and_paste_together() {
        let mut b = buf("ab\nab\nab");
        b.move_to(Pos::new(0, 1), false);
        b.add_caret_vertical(true);
        b.add_caret_vertical(true);
        assert_eq!(b.extra.len(), 2);
        b.each(|b| b.input(None, "X", false, None));
        assert_eq!(b.text(), "aXb\naXb\naXb");
        b.each(|b| b.backspace(false));
        assert_eq!(b.text(), "ab\nab\nab");
        // two carets on one line keep their places
        let mut l = buf("a a a");
        l.move_to(Pos::new(0, 0), false);
        l.add_next_occurrence(); // selects "a"
        l.add_next_occurrence();
        l.add_next_occurrence();
        assert_eq!(l.extra.len(), 2);
        l.each(|b| b.input(None, "bb", false, None));
        assert_eq!(l.text(), "bb bb bb");
        l.undo();
        assert_eq!(l.text(), "a a a"); // one undo step
        // Enter at two carets: the lower one moves down with the new line
        let mut e = buf("a
b");
        e.move_to(Pos::new(0, 1), false);
        e.add_caret(Pos::new(1, 1));
        e.each(|b| b.newline());
        e.each(|b| b.input(None, "!", false, None));
        assert_eq!(e.text(), "a
!
b
!");
        // a line per caret spreads out
        let mut p = buf("1\n2");
        p.move_to(Pos::new(0, 1), false);
        p.add_caret(Pos::new(1, 1));
        p.paste_multi("x\ny");
        assert_eq!(p.text(), "1x\n2y");
    }

    #[test]
    fn folding_hides_blocks_and_maps_rows() {
        let mut b = buf("fn a() {\n    x;\n    y;\n}\nfn b() {\n    z;\n}");
        assert_eq!(b.fold_end(0), Some(2));
        assert!(b.fold(1)); // inside the block folds the block
        assert_eq!(b.folds, [(0, 2)]);
        assert_eq!(b.screen_len(), 5);
        assert_eq!(b.screen_to_row(1), 3);
        assert_eq!(b.row_to_screen(4), 2);
        assert_eq!(b.row_to_screen(2), 0);
        // moving down from the header skips the hidden rows
        b.move_to(Pos::new(0, 0), false);
        b.vertical(1, false);
        assert_eq!(b.cur.row, 3);
        // an edit above shifts the fold below it
        b.fold(4);
        b.move_to(Pos::new(0, 0), false);
        b.input(None, "\n", false, None);
        assert_eq!(b.folds, [(5, 6)]); // the one it touched opened
        b.folds.clear();
        assert_eq!(b.screen_len(), b.lines.len());
    }

    #[test]
    fn brackets_close_step_over_and_match() {
        let mut b = buf("x");
        b.move_to(Pos::new(0, 1), false);
        b.input(None, "(", false, None);
        assert_eq!((b.text(), b.cur.col), ("x()".to_string(), 2));
        b.input(None, ")", false, None);
        assert_eq!((b.text(), b.cur.col), ("x()".to_string(), 3));
        b.left(false);
        b.backspace(false);
        assert_eq!(b.text(), "x");
        // a quote after a letter stays single (don't)
        b.input(None, "'", false, None);
        assert_eq!(b.text(), "x'");
        // wrap a selection
        let mut w = buf("ab");
        w.select(Pos::new(0, 0), Pos::new(0, 2));
        w.input(None, "[", false, None);
        assert_eq!(w.text(), "[ab]");
        let mut m = buf("f(a, (b))");
        m.move_to(Pos::new(0, 1), false);
        assert_eq!(m.matching_bracket(), Some((Pos::new(0, 1), Pos::new(0, 8))));
        m.move_to(Pos::new(0, 8), false);
        assert_eq!(m.matching_bracket(), Some((Pos::new(0, 8), Pos::new(0, 1))));
        m.move_to(Pos::new(0, 7), false);
        assert_eq!(m.matching_bracket(), Some((Pos::new(0, 7), Pos::new(0, 5))));
    }

    #[test]
    fn line_moves_copies_and_comments() {
        let mut b = buf("a\nb\nc\n");
        b.move_to(Pos::new(0, 1), false);
        b.move_lines(true, false);
        assert_eq!(b.text(), "b\na\nc\n");
        assert_eq!(b.cur, Pos::new(1, 1));
        b.move_lines(false, true);
        assert_eq!(b.text(), "b\na\na\nc\n");
        assert_eq!(b.cur.row, 1);
        b.move_to(Pos::new(0, 0), false);
        b.move_lines(false, false);
        assert_eq!(b.text(), "b\na\na\nc\n");
        let mut c = buf("fn x() {\n    y();\n}\n");
        c.select(Pos::new(0, 0), Pos::new(1, 2));
        c.toggle_comment("//");
        assert_eq!(c.text(), "// fn x() {\n//     y();\n}\n");
        c.toggle_comment("//");
        assert_eq!(c.text(), "fn x() {\n    y();\n}\n");
        c.move_to(Pos::new(2, 0), false);
        c.duplicate();
        assert_eq!(c.text(), "fn x() {\n    y();\n}\n}\n");
    }

    #[test]
    fn reload_keeps_cursor_and_can_be_undone() {
        let mut b = buf("one\ntwo\n");
        b.move_to(Pos::new(1, 2), false);
        assert!(!b.reload_from("one\ntwo\n"));
        assert!(b.reload_from("one\ntwo\nthree\n"));
        assert_eq!(b.text(), "one\ntwo\nthree\n");
        assert_eq!(b.cur, Pos::new(1, 2));
        assert!(!b.dirty());
        b.undo();
        assert_eq!(b.text(), "one\ntwo\n");
    }

    #[test]
    fn find_and_replace() {
        let mut b = buf("Foo foo
bar FOO");
        assert_eq!(b.find_all("foo", true).len(), 1);
        let all = b.find_all("foo", false);
        assert_eq!(
            all,
            vec![
                (Pos::new(0, 0), Pos::new(0, 3)),
                (Pos::new(0, 4), Pos::new(0, 7)),
                (Pos::new(1, 4), Pos::new(1, 7)),
            ]
        );
        assert_eq!(b.replace_all(&pattern("foo", false, false, false).unwrap(), "ki", false), 3);
        assert_eq!(
            b.text(),
            "ki ki
bar ki"
        );
        b.undo();
        assert_eq!(
            b.text(),
            "Foo foo
bar FOO"
        );
        assert!(b.find_all("", false).is_empty());
        assert_eq!(buf("aaa").find_all("aa", true).len(), 1);
    }

    #[test]
    fn line_endings_round_trip() {
        for t in ["a\r\nb\r\n", "a\nb", "", "x\n", "\ty\n"] {
            assert_eq!(buf(t).text(), t);
        }
    }

    #[test]
    fn typing_enter_and_backspace() {
        let mut b = buf("    fn x() {}\n");
        b.move_to(Pos::new(0, 12), false);
        b.newline();
        let pad = " ".repeat(4 + tab());
        assert_eq!(b.text(), format!("    fn x() {{\n{pad}\n    }}\n"));
        assert_eq!(b.cur, Pos::new(1, 4 + tab()));
        b.input(None, "ok", false, None);
        assert_eq!(b.lines[1].text.as_ref(), format!("{pad}ok"));
        b.move_to(Pos::new(1, 0), false);
        b.backspace(false);
        assert_eq!(b.text(), format!("    fn x() {{{pad}ok\n    }}\n"));
        assert!(b.dirty());
    }

    #[test]
    fn selection_replace_copy_and_paste_multiline() {
        let mut b = buf("one\ntwo\nthree");
        b.move_to(Pos::new(0, 1), false);
        b.move_to(Pos::new(2, 2), true);
        assert_eq!(b.copy_text(), "ne\ntwo\nth");
        b.paste("1\n2");
        assert_eq!(b.text(), "o1\n2ree");
        assert_eq!(b.cur, Pos::new(1, 1));
    }

    #[test]
    fn undo_groups_typing_and_tracks_saved_state() {
        let mut b = buf("x");
        b.move_to(Pos::new(0, 1), false);
        b.input(None, "a", false, None);
        b.input(None, "b", false, None);
        b.mark_saved();
        b.newline();
        assert!(b.dirty());
        b.undo();
        assert_eq!(b.text(), "xab");
        assert!(!b.dirty());
        b.undo();
        assert_eq!(b.text(), "x");
        b.redo();
        b.redo();
        assert_eq!(b.text(), "xab\n");
    }

    #[test]
    fn words_tabs_and_vertical_moves() {
        let mut b = buf("let foo_bar = 1;\n\tz");
        b.word(true, false);
        assert_eq!(b.cur.col, 3);
        b.word(true, false);
        assert_eq!(b.cur.col, 11);
        b.select_word(Pos::new(0, 6));
        assert_eq!(b.copy_text(), "foo_bar");
        assert_eq!(b.lines[1].display.as_ref(), "    z");
        assert_eq!(b.lines[1].vcol(1), 4);
        assert_eq!(b.lines[1].col_at(4.2), 1);
        assert_eq!(b.lines[1].dbyte(1), 4);
        assert_eq!(b.lines[1].col_at_dbyte(4), 1);
        assert_eq!(b.lines[1].col_at_dbyte(1), 0);
        b.move_to(Pos::new(0, 5), false);
        b.vertical(1, false);
        assert_eq!(b.cur, Pos::new(1, 2));
    }

    #[test]
    fn utf16_offsets_and_composing() {
        let mut b = buf("aé😀
xy");
        assert_eq!(b.offset16(Pos::new(0, 3)), 4); // the emoji is two UTF-16 units
        assert_eq!(b.offset16(Pos::new(1, 1)), 6);
        assert_eq!(b.pos16(6), Pos::new(1, 1));
        assert_eq!(b.pos16(99), Pos::new(1, 2));
        assert_eq!(
            b.text16(1..5),
            "é😀
"
        );
        b.move_to(Pos::new(1, 2), false);
        b.input(None, "ni", true, Some(2..2));
        assert_eq!(b.marked, Some((Pos::new(1, 2), Pos::new(1, 4))));
        b.input(None, "你", true, None);
        assert_eq!(b.lines[1].text.as_ref(), "xy你");
        b.input(None, "你好", false, None);
        assert_eq!(
            b.text(),
            "aé😀
xy你好"
        );
        assert_eq!(b.marked, None);
        b.undo();
        assert_eq!(
            b.text(),
            "aé😀
xy"
        );
    }

    #[test]
    fn cut_line_without_selection_and_readonly() {
        let mut b = buf("a\nb\nc");
        b.move_to(Pos::new(1, 0), false);
        assert_eq!(b.copy_text(), "b\n");
        b.cut();
        assert_eq!(b.text(), "a\nc");
        let mut r = Buffer::note("(binary file)".into());
        r.input(None, "x", false, None);
        assert!(!r.dirty());
    }
}

#[test]
fn inlays_are_drawn_but_the_caret_steps_over_them() {
    let mut l = Line::new("let x = f(1);".into());
    l.inlays = vec![(5, ": i32".into()), (10, "n: ".into())];
    l.lay();
    assert_eq!(l.display.as_ref(), "let x: i32 = f(n: 1);");
    assert_eq!(l.hints, vec![5..10, 15..18]);
    assert_eq!(l.vcol(5), 5); // caret right after x: before the hint
    assert_eq!(l.vcol(6), 11);
    assert_eq!(l.cbyte(10), 18); // the 1 itself
    assert_eq!(l.dbyte(10), 15);
    assert_eq!(l.col_at(7.), 5); // a click on the hint
    assert_eq!(l.col_at(18.2), 10);
    assert_eq!(l.col_at(19.), 11);
    let mut e = Line::new("ab".into());
    e.inlays = vec![(2, " // end".into())];
    e.lay();
    assert_eq!(e.display.as_ref(), "ab // end");
    assert_eq!(e.col_at(5.), 2);
}

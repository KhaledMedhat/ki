//! Syntax colours from TextMate grammars (`contributes.grammars` of installed extensions),
//! for files no built-in tree-sitter grammar covers.
// ponytail: tokenizes the whole file on every edit and keeps no per-line state; cache the
// state at each line start if big files lag.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use fancy_regex::Regex;
use serde_json::Value;

use crate::syntax::Kind;

enum Rule {
    Match { re: Lazy, name: Option<String>, caps: Vec<(usize, String)> },
    Block {
        begin: Lazy,
        end: String,
        name: Option<String>,
        content: Option<String>,
        begin_caps: Vec<(usize, String)>,
        end_caps: Vec<(usize, String)>,
        patterns: Vec<usize>,
        end_last: bool,
    },
    /// Patterns to try in turn (a `patterns` list, a repository entry, an include).
    Group(Vec<usize>),
}

pub struct Grammar {
    rules: Vec<Rule>,
    root: usize,
    ends: Mutex<HashMap<String, Option<Re>>>,
    flat: Mutex<HashMap<usize, Arc<Vec<usize>>>>,
    /// Every pattern compiled (on background threads): colouring no longer stalls.
    pub ready: std::sync::atomic::AtomicBool,
}

/// A compiled pattern. One with `\G` (where the search starts) is run on the rest of the
/// line, with `\G` as its start.
#[derive(Clone)]
struct Re {
    re: Regex,
    /// With `\G`: the pattern where `\G` cannot match (anywhere but where the last match ended).
    nog: Option<Regex>,
}

/// A pattern compiled the first time it is tried: big grammars (C++) load at once
/// instead of compiling thousands of patterns a file never uses.
struct Lazy(String, std::sync::OnceLock<Option<Re>>);

impl Lazy {
    fn new(src: &str) -> Lazy {
        Lazy(src.to_string(), std::sync::OnceLock::new())
    }

    fn get(&self) -> Option<&Re> {
        self.1.get_or_init(|| regex(&self.0)).as_ref()
    }
}

/// Group spans of a match, in line bytes.
type Spans = Vec<Option<(usize, usize)>>;

impl Re {
    fn at(&self, line: &str, pos: usize, anchor: Option<usize>) -> Option<Spans> {
        let (re, hay, from, off) = match &self.nog {
            Some(_) if anchor == Some(pos) => (&self.re, &line[pos..], 0, pos),
            Some(nog) => (nog, line, pos, 0),
            None => (&self.re, line, pos, 0),
        };
        let c = re.captures_from_pos(hay, from).ok()??;
        Some((0..c.len()).map(|i| c.get(i).map(|m| (m.start() + off, m.end() + off))).collect())
    }
}

/// Oniguruma bits fancy-regex reads differently. Lines are matched with their line break,
/// so `$` (multi-line) is the end of the line.
fn regex(src: &str) -> Option<Re> {
    let nog = if src.contains("\\G") { Some(compile(&src.replace("\\G", "(?!)")).ok()?) } else { None };
    Some(Re { re: compile(&src.replace("\\G", "^")).ok()?, nog })
}

fn compile(src: &str) -> Result<Regex, fancy_regex::Error> {
    // Surrogates never occur in Rust strings: a null stands in.
    let s = calls(&names(&hexes(src))).replace("\\N", "[^\\n]").replace("\\p{Surrogate}", "\\x{0}").replace("\\R", "(?:\\r\\n|[\\n\\r])");
    let s = s.replace("\\h", "[0-9a-fA-F]").replace("\\H", "[^0-9a-fA-F]").replace("\\z", "$").replace("\\Z", "$").replace("\\A", "^");
    Regex::new(&format!("(?m){s}"))
}

/// Oniguruma's `\x{85 2028}` (several code points in one escape) as one escape each.
fn hexes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("\\x{") {
        let Some(j) = rest[i..].find('}') else { break };
        let (pre, body) = (&rest[..i], &rest[i + 3..i + j]);
        out.push_str(pre);
        if pre.ends_with('\\') && pre.chars().rev().take_while(|&c| c == '\\').count() % 2 == 1 {
            out.push_str(&rest[i..=i + j]);
        } else {
            body.split_whitespace().for_each(|h| out.push_str(&format!("\\x{{{h}}}")));
        }
        rest = &rest[i + j + 1..];
    }
    out + rest
}

/// Group names with hyphens (`(?<type-name>`) made plain, and `{2,0}` (Oniguruma reads
/// a reversed range as `{0,2}`) put the right way round.
fn names(s: &str) -> String {
    static RE: std::sync::LazyLock<(Regex, Regex)> = std::sync::LazyLock::new(|| {
        (Regex::new(r"(\(\?<|\\[kg]<)([A-Za-z0-9_-]+)>").unwrap(), Regex::new(r"\{(\d+),(\d+)\}").unwrap())
    });
    let s = RE.0.replace_all(s, |c: &fancy_regex::Captures| format!("{}{}>", &c[1], c[2].replace('-', "_")));
    RE.1.replace_all(&s, |c: &fancy_regex::Captures| {
        let (a, b) = (c[1].parse::<u32>().unwrap_or(0), c[2].parse::<u32>().unwrap_or(0));
        if a > b { format!("{{{b},{a}}}") } else { c[0].to_string() }
    })
    .into_owned()
}

/// Where the group opening at `at` ends (the index of its `)`), skipping escapes and classes.
fn group_end(s: &[u8], at: usize) -> Option<usize> {
    let (mut depth, mut class, mut i) = (0, 0, at);
    while i < s.len() {
        match s[i] {
            b'\\' => i += 1,
            b'[' => class += 1,
            b']' if class > 0 => class -= 1,
            b'(' if class == 0 => depth += 1,
            b')' if class == 0 => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Oniguruma's subexpression calls (`\g<name>`), which fancy-regex lacks, written out:
/// each call becomes a copy of the group, its own groups made non-capturing so the
/// numbering stays. Calls that recurse deeper than a few levels never match.
fn calls(src: &str) -> String {
    if !src.contains("\\g<") {
        return src.to_string();
    }
    let b = src.as_bytes();
    let mut groups: HashMap<String, String> = HashMap::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i..].starts_with(b"(?<") && !b[i..].starts_with(b"(?<=") && !b[i..].starts_with(b"(?<!")
            && let Some(n) = src[i + 3..].find('>')
            && let Some(e) = group_end(b, i)
        {
            groups.insert(src[i + 3..i + 3 + n].to_string(), src[i + 4 + n..e].to_string());
        }
        i += 1;
    }
    fn plain(s: &str) -> String {
        let b = s.as_bytes();
        let (mut out, mut i, mut class) = (String::new(), 0, 0);
        while i < b.len() {
            let c = b[i];
            if c == b'\\' {
                let n = s[i + 1..].chars().next().map_or(0, char::len_utf8);
                out.push_str(&s[i..i + 1 + n]);
                i += 1 + n;
                continue;
            }
            match c {
                b'[' => class += 1,
                b']' if class > 0 => class -= 1,
                b'(' if class == 0 && b[i..].starts_with(b"(?<") && !b[i..].starts_with(b"(?<=") && !b[i..].starts_with(b"(?<!") => {
                    if let Some(n) = s[i..].find('>') {
                        out.push_str("(?:");
                        i += n + 1;
                        continue;
                    }
                }
                b'(' if class == 0 && b.get(i + 1) != Some(&b'?') => {
                    out.push_str("(?:");
                    i += 1;
                    continue;
                }
                _ => {}
            }
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }
    fn fill(s: &str, groups: &HashMap<String, String>, depth: usize) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(i) = rest.find("\\g<") {
            let odd = rest[..i].chars().rev().take_while(|&c| c == '\\').count() % 2 == 1;
            let Some(n) = rest[i + 3..].find('>') else { break };
            let name = &rest[i + 3..i + 3 + n];
            out.push_str(&rest[..i]);
            match groups.get(name) {
                _ if odd => out.push_str(&rest[i..i + 4 + n]),
                Some(body) if depth < 4 && out.len() < 50_000 => out.push_str(&format!("(?:{})", fill(&plain(body), groups, depth + 1))),
                _ => out.push_str("[^\\s\\S]"),
            }
            rest = &rest[i + 4 + n..];
        }
        out + rest
    }
    fill(src, &groups, 0)
}

fn caps(v: &Value) -> Vec<(usize, String)> {
    v.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, c)| Some((k.parse().ok()?, c["name"].as_str()?.to_string())))
        .collect()
}

struct Builder<'a> {
    rules: Vec<Rule>,
    repo: &'a serde_json::Map<String, Value>,
    named: HashMap<String, usize>,
}

impl Builder<'_> {
    fn list(&mut self, v: &Value) -> Vec<usize> {
        v.as_array().into_iter().flatten().map(|p| self.rule(p)).collect()
    }

    fn rule(&mut self, v: &Value) -> usize {
        let s = |k: &str| v[k].as_str().map(str::to_string);
        if let Some(inc) = v["include"].as_str() {
            return match inc {
                "$self" | "$base" => 0,
                _ if inc.starts_with('#') => self.named(&inc[1..]),
                // another language's grammar: not loaded
                _ => self.push(Rule::Group(vec![])),
            };
        }
        if let Some(m) = v["match"].as_str() {
            let rule = Rule::Match { re: Lazy::new(m), name: s("name"), caps: caps(&v["captures"]) };
            return self.push(rule);
        }
        if let Some(b) = v["begin"].as_str() {
            let at = self.push(Rule::Group(vec![]));
            let both = caps(&v["captures"]);
            let pick = |k: &str| { let c = caps(&v[k]); if c.is_empty() { both.clone() } else { c } };
            let (begin_caps, end_caps) = (pick("beginCaptures"), pick("endCaptures"));
            let patterns = self.list(&v["patterns"]);
            self.rules[at] = Rule::Block {
                begin: Lazy::new(b),
                // `while` blocks run to the end of their line
                end: v["end"].as_str().unwrap_or("$").to_string(),
                name: s("name"),
                content: s("contentName"),
                begin_caps,
                end_caps,
                patterns,
                end_last: v["applyEndPatternLast"].as_u64() == Some(1) || v["applyEndPatternLast"] == true,
            };
            return at;
        }
        let at = self.push(Rule::Group(vec![]));
        let mut list = self.list(&v["patterns"]);
        if let Some(r) = v["repository"].as_object() {
            // a nested repository: its names are only found through its own patterns here
            for (k, x) in r {
                if !self.named.contains_key(k) {
                    let id = self.rule(x);
                    self.named.insert(k.clone(), id);
                }
            }
        }
        if let Rule::Group(g) = &mut self.rules[at] {
            g.append(&mut list);
        }
        at
    }

    fn named(&mut self, k: &str) -> usize {
        if let Some(&id) = self.named.get(k) {
            return id;
        }
        let at = self.push(Rule::Group(vec![]));
        self.named.insert(k.to_string(), at);
        if let Some(v) = self.repo.get(k) {
            let id = self.rule(v);
            self.rules[at] = Rule::Group(vec![id]);
        }
        at
    }

    fn push(&mut self, r: Rule) -> usize {
        self.rules.push(r);
        self.rules.len() - 1
    }
}

impl Grammar {
    pub fn from_json(v: &Value) -> Self {
        let empty = serde_json::Map::new();
        let mut b = Builder { rules: vec![Rule::Group(vec![])], repo: v["repository"].as_object().unwrap_or(&empty), named: HashMap::new() };
        let top = b.list(&v["patterns"]);
        b.rules[0] = Rule::Group(top);
        Grammar { rules: b.rules, root: 0, ends: Default::default(), flat: Default::default(), ready: Default::default() }
    }

    /// The match and block rules group `id` stands for, in order.
    fn flat(&self, id: usize) -> Arc<Vec<usize>> {
        if let Some(f) = self.flat.lock().unwrap().get(&id) {
            return f.clone();
        }
        let mut out = vec![];
        let mut seen = vec![];
        self.flatten(id, &mut out, &mut seen);
        let f = Arc::new(out);
        self.flat.lock().unwrap().insert(id, f.clone());
        f
    }

    fn flatten(&self, id: usize, out: &mut Vec<usize>, seen: &mut Vec<usize>) {
        match &self.rules[id] {
            Rule::Group(g) => {
                if seen.contains(&id) {
                    return;
                }
                seen.push(id);
                for &r in g {
                    self.flatten(r, out, seen);
                }
            }
            _ => out.push(id),
        }
    }

    fn end_re(&self, src: &str) -> Option<Re> {
        if let Some(r) = self.ends.lock().unwrap().get(src) {
            return r.clone();
        }
        let r = regex(src);
        self.ends.lock().unwrap().insert(src.to_string(), r.clone());
        r
    }

    /// Colours of `src`: byte ranges and their kinds, in order, not overlapping. A line
    /// seen before with the same open blocks comes from `memo`.
    pub fn highlight(&self, src: &str, memo: &mut Memo) -> Vec<(Range<usize>, Kind)> {
        let mut stack: Vec<Frame> = vec![];
        let mut out = vec![];
        let mut base = 0;
        let mut next = Memo::default();
        for full in src.split_inclusive('\n') {
            let key = (full.to_string(), stack.clone());
            let (toks, after) = match memo.0.remove(&key).or_else(|| next.0.get(&key).cloned()) {
                Some(hit) => hit,
                None => {
                    let toks = self.line(full, &mut stack);
                    (toks, stack.clone())
                }
            };
            stack = after.clone();
            out.extend(toks.iter().map(|(r, k)| (base + r.start..base + r.end, *k)));
            next.0.insert(key, (toks, after));
            base += full.len();
        }
        *memo = next;
        out
    }

    /// Colours of one line (with its line break), from and to the blocks open around it.
    fn line(&self, full: &str, stack: &mut Vec<Frame>) -> Vec<(Range<usize>, Kind)> {
        let mut out = vec![];
        {
            let owned;
            let line: &str = if full.ends_with('\n') {
                full
            } else {
                owned = format!("{full}\n");
                &owned
            };
            let mut paint: Vec<Option<Kind>> = vec![None; line.len()];
            let mut pushed: Option<(usize, usize)> = None;
            // where the last match ended: the only place `\G` matches
            let mut anchor: Option<usize> = None;
            let fill = |paint: &mut Vec<Option<Kind>>, r: Range<usize>, k: Option<Kind>| {
                if let Some(k) = k {
                    for p in &mut paint[r] {
                        *p = Some(k);
                    }
                }
            };
            let mut pos = 0;
            let mut guard = 0;
            while pos < line.len() && guard < 2000 {
                guard += 1;
                let inside = stack.last().and_then(|f| f.scope);
                let (pats, end, end_last) = match stack.last() {
                    Some(f) => match &self.rules[f.rule] {
                        Rule::Block { patterns, end_last, .. } => {
                            let mut v = vec![];
                            for &p in patterns {
                                v.extend(self.flat(p).iter().copied());
                            }
                            (Arc::new(v), self.end_re(&f.end), *end_last)
                        }
                        _ => (Arc::new(vec![]), None, false),
                    },
                    None => (self.flat(self.root), None, false),
                };
                // the earliest match wins; on a tie the end pattern first (unless told last), then list order
                let mut best: Best = None;
                if let Some(e) = end.as_ref().filter(|_| !end_last) {
                    consider(e, line, pos, anchor, None, &mut best);
                }
                for &p in pats.iter() {
                    let re = match &self.rules[p] {
                        Rule::Match { re, .. } => re.get(),
                        Rule::Block { begin, .. } => begin.get(),
                        Rule::Group(_) => None,
                    };
                    if let Some(re) = re {
                        consider(re, line, pos, anchor, Some(p), &mut best);
                    }
                }
                if let Some(e) = end.as_ref().filter(|_| end_last) {
                    consider(e, line, pos, anchor, None, &mut best);
                }
                let Some((s, who, c)) = best else {
                    fill(&mut paint, pos..line.len(), inside);
                    break;
                };
                let m = c[0].unwrap();
                let m = m.0..m.1;
                anchor = Some(m.end);
                fill(&mut paint, pos..s, inside);
                let groups = |paint: &mut Vec<Option<Kind>>, list: &[(usize, String)]| {
                    for (i, name) in list {
                        if let Some(&Some((a, b))) = c.get(*i) {
                            fill(paint, a..b, kind(name));
                        }
                    }
                };
                let zero = m.is_empty();
                // a block that would open again here without eating anything: skip a character
                if zero && who.is_some() && pushed == Some((pos, who.unwrap())) {
                    let n = line[pos..].chars().next().map_or(1, char::len_utf8);
                    fill(&mut paint, pos..pos + n, inside);
                    pos += n;
                    continue;
                }
                match who {
                    None => {
                        let f = stack.pop().unwrap();
                        if let Rule::Block { name, end_caps, .. } = &self.rules[f.rule] {
                            fill(&mut paint, m.clone(), name.as_deref().and_then(kind).or(stack.last().and_then(|f| f.scope)));
                            groups(&mut paint, end_caps);
                        }
                    }
                    Some(p) => match &self.rules[p] {
                        Rule::Match { name, caps, .. } => {
                            fill(&mut paint, m.clone(), name.as_deref().and_then(kind).or(inside));
                            groups(&mut paint, caps);
                        }
                        Rule::Block { end, name, content, begin_caps, .. } => {
                            let outer = name.as_deref().and_then(kind).or(inside);
                            fill(&mut paint, m.clone(), outer);
                            groups(&mut paint, begin_caps);
                            // \1 in the end pattern is what the begin pattern caught
                            let mut e = end.clone();
                            for i in 1..10 {
                                let k = format!("\\{i}");
                                if e.contains(&k) {
                                    let caught = c.get(i).copied().flatten().map_or("", |(a, b)| &line[a..b]);
                                    e = e.replace(&k, &fancy_regex::escape(caught));
                                }
                            }
                            let scope = content.as_deref().and_then(kind).or(outer);
                            stack.push(Frame { rule: p, end: e, scope });
                            pushed = Some((pos, p));
                            if stack.len() > 100 {
                                stack.clear();
                            }
                        }
                        Rule::Group(_) => {}
                    },
                }
                if zero && matches!(who.map(|p| &self.rules[p]), Some(Rule::Match { .. })) {
                    // an empty match: step one character so the loop moves on
                    let n = line[pos..].chars().next().map_or(1, char::len_utf8);
                    fill(&mut paint, pos..pos + n, stack.last().and_then(|f| f.scope));
                    pos += n;
                } else {
                    pos = m.end;
                }
                if pos >= line.len() {
                    break;
                }
            }
            // runs of one kind become ranges
            let mut i = 0;
            paint.truncate(full.len());
            while i < paint.len() {
                let k = paint[i];
                let mut j = i + 1;
                while j < paint.len() && paint[j] == k {
                    j += 1;
                }
                if let Some(k) = k {
                    out.push((i..j, k));
                }
                i = j;
            }
        }
        out
    }
}

/// A block open at a line's start: its rule, end pattern (with what it caught filled in)
/// and the colour of what is inside.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Frame {
    rule: usize,
    end: String,
    scope: Option<Kind>,
}

/// Lines already coloured, by their text and the blocks open before them.
#[derive(Default)]
pub struct Memo(HashMap<(String, Vec<Frame>), (Vec<(Range<usize>, Kind)>, Vec<Frame>)>);

type Best = Option<(usize, Option<usize>, Spans)>;

/// Keeps `re`'s match from `pos` if it starts before the best so far.
fn consider(re: &Re, line: &str, pos: usize, anchor: Option<usize>, who: Option<usize>, best: &mut Best) {
    if let Some(c) = re.at(line, pos, anchor) {
        let s = c[0].map_or(usize::MAX, |m| m.0);
        if best.as_ref().is_none_or(|b| s < b.0) {
            *best = Some((s, who, c));
        }
    }
}

/// What a TextMate scope is drawn as.
fn kind(scope: &str) -> Option<Kind> {
    let has = |p: &str| scope.split(' ').any(|s| s.starts_with(p));
    Some(if has("comment") || has("punctuation.definition.comment") {
        Kind::Comment
    } else if has("string") || has("punctuation.definition.string") {
        Kind::String
    } else if has("constant.numeric") || has("constant.language") || has("constant.character") {
        Kind::Number
    } else if has("keyword") || has("storage") {
        Kind::Keyword
    } else if has("entity.name.function") || has("support.function") {
        Kind::Function
    } else if has("entity.name.type") || has("entity.name.class") || has("support.type") || has("support.class") || has("entity.name.namespace") || has("entity.other.inherited-class") || has("entity.other.attribute-name") {
        Kind::Type
    } else if has("variable.parameter") || has("variable.language") {
        Kind::SelfKw
    } else if has("entity.name.tag") {
        Kind::Tag
    } else {
        return None;
    })
}

/// Grammars of installed extensions: (file extensions, grammar file).
static FILES: Mutex<Option<Vec<(Vec<String>, PathBuf)>>> = Mutex::new(None);
type Loaded = HashMap<PathBuf, Option<Arc<Grammar>>>;
static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);

/// Forget what was read (an extension was installed or removed).
pub fn reset() {
    *FILES.lock().unwrap() = None;
    *LOADED.lock().unwrap() = None;
}

/// The grammar an installed extension gives files like `path`.
pub fn for_path(path: &Path) -> Option<Arc<Grammar>> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let file = {
        let mut f = FILES.lock().unwrap();
        let list = f.get_or_insert_with(crate::openvsx::grammar_files);
        list.iter().find(|(exts, _)| exts.contains(&ext))?.1.clone()
    };
    let mut l = LOADED.lock().unwrap();
    l.get_or_insert_with(HashMap::new)
        .entry(file.clone())
        .or_insert_with(|| {
            let text = std::fs::read_to_string(&file).ok()?;
            let v: Value = serde_json::from_str(&crate::theme::strip_jsonc(&text)).ok()?;
            let g = Arc::new(Grammar::from_json(&v));
            warm(g.clone());
            Some(g)
        })
        .clone()
}

/// Compiles every pattern of `g` on a few background threads, then marks it ready. A big
/// grammar (C++) takes most of a second; the editor shows plain text until then.
fn warm(g: Arc<Grammar>) {
    std::thread::spawn(move || {
        let n = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
        std::thread::scope(|s| {
            for k in 0..n {
                let g = &g;
                s.spawn(move || {
                    for r in g.rules.iter().skip(k).step_by(n) {
                        match r {
                            Rule::Match { re, .. } => drop(re.get()),
                            Rule::Block { begin, .. } => drop(begin.get()),
                            Rule::Group(_) => {}
                        }
                    }
                });
            }
        });
        g.ready.store(true, std::sync::atomic::Ordering::Release);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_grammar_colours_keywords_strings_and_block_comments() {
        let g = Grammar::from_json(&serde_json::json!({
            "patterns": [{ "include": "#kw" }, { "include": "#str" }, { "begin": "/\\*", "end": "\\*/", "name": "comment.block" }],
            "repository": {
                "kw": { "match": "\\b(let|fn)\\b", "name": "keyword.control" },
                "str": { "begin": "(\")", "end": "\\1", "name": "string.quoted", "patterns": [{ "match": "\\\\.", "name": "constant.character.escape" }] }
            }
        }));
        let src = "let a = \"x\\ny\" /* one\ntwo */ fn";
        let got: Vec<(&str, Kind)> = g.highlight(src, &mut Memo::default()).into_iter().map(|(r, k)| (&src[r], k)).collect();
        assert_eq!(got, vec![
            ("let", Kind::Keyword),
            ("\"x", Kind::String),
            ("\\n", Kind::Number),
            ("y\"", Kind::String),
            ("/* one\n", Kind::Comment),
            ("two */", Kind::Comment),
            ("fn", Kind::Keyword),
        ]);
    }
}

#[test]
#[ignore]
fn real_grammar_smoke() {
    // KI_TM=<grammar.json> KI_TM_SRC=<file> cargo test real_grammar_smoke -- --ignored --nocapture
    let g = std::fs::read_to_string(std::env::var("KI_TM").unwrap()).unwrap();
    let t = std::time::Instant::now();
    let g = Grammar::from_json(&serde_json::from_str(&crate::theme::strip_jsonc(&g)).unwrap());
    println!("loaded in {:?}", t.elapsed());
    let g = Arc::new(g);
    warm(g.clone());
    while !g.ready.load(std::sync::atomic::Ordering::Acquire) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    println!("compiled in {:?}", t.elapsed());
    let src = std::fs::read_to_string(std::env::var("KI_TM_SRC").unwrap()).unwrap();
    let t = std::time::Instant::now();
    let mut memo = Memo::default();
    let out = g.highlight(&src, &mut memo);
    println!("{} ranges in {:?}", out.len(), t.elapsed());
    let edited = src.replacen("greet", "greets", 1);
    let t = std::time::Instant::now();
    let again = g.highlight(&edited, &mut memo);
    println!("after an edit: {} ranges in {:?}", again.len(), t.elapsed());
    for (r, k) in out.iter().take(40) {
        println!("{k:?} {:?}", &src[r.clone()]);
    }
}

#[test]
fn oniguruma_calls_and_escapes_are_written_out() {
    assert_eq!(hexes(r"[\x{85 2028}a]\\x{1}"), r"[\x{85}\x{2028}a]\\x{1}");
    let re = compile(r"(?<n>[a-z]+|\((\g<n>)\))=(\d)").unwrap();
    let c = re.captures("((ab))=7").unwrap().unwrap();
    assert_eq!((&c[0], &c[3]), ("((ab))=7", "7"));
    assert!(compile(r"a\Nb").unwrap().is_match("axb").unwrap());
    assert_eq!(names(r"(?<type-name>x)\k<type-name>a{2,0}b{1,3}"), r"(?<type_name>x)\k<type_name>a{0,2}b{1,3}");
}

#[test]
#[ignore]
fn real_grammar_failures() {
    let mut out = vec![];
    for f in std::env::var("KI_TM").unwrap().split(';') {
    let g = std::fs::read_to_string(f).unwrap();
    let Ok(v) = serde_json::from_str::<Value>(&crate::theme::strip_jsonc(&g)) else { continue };
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(o) => {
                for k in ["match", "begin", "end"] {
                    if let Some(s) = o.get(k).and_then(Value::as_str)
                        && (k == "match" || k == "begin" || !(1..10).any(|n| s.contains(&format!("\\{n}"))))
                        && regex(s).is_none()
                    {
                        let e = compile(&s.replace("\\G", "^")).err().map(|e| e.to_string()).unwrap_or_default().replace('\n', " ");
                        out.push(format!("{e} || {}", s.chars().take(80).collect::<String>().replace('\n', " ")));
                    }
                }
                o.values().for_each(|x| walk(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(&v, &mut out);
    }
    println!("{} failed", out.len());
    let kinds: HashMap<String, usize> = HashMap::new();
    for e in &out {
        println!("{e}");
    }
    for (k, n) in kinds {
        println!("{n} {k}");
    }
}

#[test]
#[ignore]
fn real_grammar_rule() {
    let g = std::fs::read_to_string(std::env::var("KI_TM").unwrap()).unwrap();
    let v: Value = serde_json::from_str(&crate::theme::strip_jsonc(&g)).unwrap();
    let src = v["patterns"][20]["begin"].as_str().unwrap();
    println!("compiled: {}", regex(src).is_some());
    if let Err(e) = Regex::new(&format!("(?m){src}")) { println!("{e}"); }
}

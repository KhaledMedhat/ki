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
    Match { re: Option<Re>, name: Option<String>, caps: Vec<(usize, String)> },
    Block {
        begin: Option<Re>,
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
}

/// A compiled pattern. One with `\G` (where the search starts) is run on the rest of the
/// line, with `\G` as its start.
#[derive(Clone)]
struct Re {
    re: Regex,
    /// With `\G`: the pattern where `\G` cannot match (anywhere but where the last match ended).
    nog: Option<Regex>,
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
    let fix = |s: &str| s.replace("\\h", "[0-9a-fA-F]").replace("\\H", "[^0-9a-fA-F]").replace("\\z", "$").replace("\\Z", "$").replace("\\A", "^");
    let nog = if src.contains("\\G") { Some(Regex::new(&format!("(?m){}", fix(&src.replace("\\G", "(?!)")))).ok()?) } else { None };
    let s = src.replace("\\G", "^").replace("\\h", "[0-9a-fA-F]").replace("\\H", "[^0-9a-fA-F]").replace("\\z", "$").replace("\\Z", "$").replace("\\A", "^");
    Some(Re { re: Regex::new(&format!("(?m){s}")).ok()?, nog })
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
            let rule = Rule::Match { re: regex(m), name: s("name"), caps: caps(&v["captures"]) };
            return self.push(rule);
        }
        if let Some(b) = v["begin"].as_str() {
            let at = self.push(Rule::Group(vec![]));
            let both = caps(&v["captures"]);
            let pick = |k: &str| { let c = caps(&v[k]); if c.is_empty() { both.clone() } else { c } };
            let (begin_caps, end_caps) = (pick("beginCaptures"), pick("endCaptures"));
            let patterns = self.list(&v["patterns"]);
            self.rules[at] = Rule::Block {
                begin: regex(b),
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
        Grammar { rules: b.rules, root: 0, ends: Default::default(), flat: Default::default() }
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
                        Rule::Match { re, .. } => re.as_ref(),
                        Rule::Block { begin, .. } => begin.as_ref(),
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
            Some(Arc::new(Grammar::from_json(&v)))
        })
        .clone()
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
    let g = Grammar::from_json(&serde_json::from_str(&crate::theme::strip_jsonc(&g)).unwrap());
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
#[ignore]
fn real_grammar_failures() {
    let g = std::fs::read_to_string(std::env::var("KI_TM").unwrap()).unwrap();
    let v: Value = serde_json::from_str(&crate::theme::strip_jsonc(&g)).unwrap();
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(o) => {
                for k in ["match", "begin", "end"] {
                    if let Some(s) = o.get(k).and_then(Value::as_str)
                        && (k != "end" || !s.contains("\\1"))
                        && regex(s).is_none()
                    {
                        let t = s.replace("\\G", "^").replace("\\h", "[0-9a-fA-F]");
                        let e = Regex::new(&format!("(?m){t}")).err().map(|e| e.to_string()).unwrap_or_default();
                        out.push(e);
                    }
                }
                o.values().for_each(|x| walk(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = vec![];
    walk(&v, &mut out);
    println!("{} failed", out.len());
    let mut kinds: HashMap<String, usize> = HashMap::new();
    for e in &out {
        *kinds.entry(e.chars().take(70).collect()).or_default() += 1;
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

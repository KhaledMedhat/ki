//! An agent's answer as blocks to draw: markdown read with pulldown-cmark.

use std::ops::Range;
use std::path::Path;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd, TextMergeStream};

use crate::syntax;

/// How a stretch of text is set.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mark {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
}

/// Text with its marks (in order, not overlapping) and what its links open.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rich {
    pub text: String,
    pub marks: Vec<(Range<usize>, Mark)>,
    pub links: Vec<(Range<usize>, String)>,
}

impl Rich {
    /// `text` as it is, its web addresses as links.
    pub fn plain(text: &str) -> Rich {
        let mut r = Rich::default();
        r.push(text, Mark::default());
        r
    }

    fn push(&mut self, t: &str, m: Mark) {
        let a = self.text.len();
        self.text.push_str(t);
        let mut at = a;
        for u in if m.link || m.code { vec![] } else { urls(t) } {
            let (s, e) = (a + u.start, a + u.end);
            if at < s && m != Mark::default() {
                self.marks.push((at..s, m));
            }
            self.marks.push((s..e, Mark { link: true, ..m }));
            self.links.push((s..e, t[u].to_string()));
            at = e;
        }
        if at < self.text.len() && m != Mark::default() {
            self.marks.push((at..self.text.len(), m));
        }
    }
}

/// Where the web addresses in `t` are, without the punctuation that ends a sentence or
/// closes a bracket opened before them.
pub fn urls(t: &str) -> Vec<Range<usize>> {
    let (mut out, mut at) = (vec![], 0);
    while let Some(i) = t[at..].find("http").map(|i| i + at) {
        at = i + 4;
        let Some(host) = ["https://", "http://"].iter().find(|p| t[i..].starts_with(**p)).map(|p| i + p.len()) else {
            continue;
        };
        let stop = |c: char| c.is_whitespace() || c.is_control() || "<>\"'`|\\^{}".contains(c);
        let mut e = t[i..].find(stop).map_or(t.len(), |n| i + n);
        while let Some(c) = t[host..e].chars().next_back() {
            let open = match c {
                ')' => '(',
                ']' => '[',
                '.' | ',' | ';' | ':' | '!' | '?' | '*' => '\0',
                _ => break,
            };
            if open != '\0' && t[host..e].matches(open).count() >= t[host..e].matches(c).count() {
                break;
            }
            e -= c.len_utf8();
        }
        if e > host {
            out.push(i..e);
            at = e;
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Para,
    /// A heading and its level (1 for #).
    Head(u8),
    Quote,
    /// A list item: how deep, and its marker ("" for a dot; None for a later paragraph of it).
    Item(usize, Option<String>),
}

pub enum Block {
    Text(Kind, Rich),
    Code { lang: String, text: String, ink: Vec<(Range<usize>, syntax::Kind)> },
    Table(Vec<Vec<Rich>>),
    Rule,
}

/// `src` as blocks. `target` says what inline code opens, if it names something (a file).
pub fn parse(src: &str, target: &dyn Fn(&str) -> Option<String>) -> Vec<Block> {
    let mut out = vec![];
    let mut cur = Rich::default();
    let mut mark = Mark::default();
    let mut link: Option<(usize, String)> = None;
    let mut lists: Vec<Option<u64>> = vec![];
    let mut marker: Option<String> = None;
    let (mut head, mut quote) = (0u8, 0);
    let mut code: Option<(String, String)> = None;
    let (mut rows, mut row) = (vec![], vec![]);

    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    // Merged, or an address with a "_" in it comes in pieces.
    for e in TextMergeStream::new(Parser::new_ext(src, opts)) {
        let flush = matches!(
            e,
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::HtmlBlock)
                | Event::Start(Tag::List(_) | Tag::CodeBlock(_) | Tag::Table(_) | Tag::BlockQuote(_))
                | Event::Rule
        );
        if flush && !cur.text.trim().is_empty() {
            let kind = match lists.len() {
                _ if head > 0 => Kind::Head(head),
                0 if quote > 0 => Kind::Quote,
                0 => Kind::Para,
                n => Kind::Item(n - 1, marker.take()),
            };
            out.push(Block::Text(kind, std::mem::take(&mut cur)));
        }
        match e {
            Event::Text(t) => match &mut code {
                Some((_, body)) => body.push_str(&t),
                None => cur.push(&t, mark),
            },
            Event::Code(t) => {
                let to = if mark.link { None } else { target(&t) };
                let a = cur.text.len();
                cur.push(&t, Mark { code: true, link: mark.link || to.is_some(), ..mark });
                cur.links.extend(to.map(|to| (a..cur.text.len(), to)));
            }
            Event::Html(t) | Event::InlineHtml(t) => cur.push(&t, mark),
            Event::SoftBreak => cur.push(" ", mark),
            Event::HardBreak => cur.push("\n", mark),
            Event::Rule => out.push(Block::Rule),
            Event::TaskListMarker(done) => marker = Some(if done { "[x]" } else { "[ ]" }.into()),
            Event::Start(t) => match t {
                Tag::Strong => mark.bold = true,
                Tag::Emphasis => mark.italic = true,
                Tag::Strikethrough => mark.strike = true,
                Tag::Link { dest_url, .. } => {
                    mark.link = true;
                    link = Some((cur.text.len(), dest_url.to_string()));
                }
                Tag::Heading { level, .. } => head = level as u8,
                Tag::BlockQuote(_) => quote += 1,
                Tag::List(n) => lists.push(n),
                Tag::Item => {
                    marker = Some(match lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            format!("{}.", *n - 1)
                        }
                        _ => String::new(),
                    })
                }
                Tag::CodeBlock(k) => {
                    let lang = match k {
                        CodeBlockKind::Fenced(l) => l.split([' ', ',', '{']).next().unwrap_or_default().to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code = Some((lang, String::new()));
                }
                _ => {}
            },
            Event::End(t) => match t {
                TagEnd::Strong => mark.bold = false,
                TagEnd::Emphasis => mark.italic = false,
                TagEnd::Strikethrough => mark.strike = false,
                TagEnd::Link => {
                    mark.link = false;
                    if let Some((a, to)) = link.take() {
                        cur.links.push((a..cur.text.len(), to));
                    }
                }
                TagEnd::Heading(_) => head = 0,
                TagEnd::BlockQuote(_) => quote -= 1,
                TagEnd::List(_) => {
                    lists.pop();
                }
                TagEnd::CodeBlock => {
                    if let Some((lang, text)) = code.take() {
                        let text = text.trim_end().to_string();
                        let ink = lang_of(&lang).map_or(vec![], |l| syntax::highlight(l, &text));
                        out.push(Block::Code { lang, text, ink });
                    }
                }
                TagEnd::TableCell => row.push(std::mem::take(&mut cur)),
                TagEnd::TableHead | TagEnd::TableRow => rows.push(std::mem::take(&mut row)),
                TagEnd::Table => out.push(Block::Table(std::mem::take(&mut rows))),
                _ => {}
            },
            _ => {}
        }
    }
    out
}

/// The highlighter for a fence's language name.
pub fn lang_of(name: &str) -> Option<&'static syntax::Lang> {
    let name = name.to_ascii_lowercase();
    let ext = match name.as_str() {
        "rust" => "rs",
        "python" => "py",
        "javascript" => "js",
        "typescript" => "ts",
        "shell" | "zsh" | "console" => "sh",
        n => n,
    };
    syntax::for_path(Path::new(&format!("x.{ext}")))
}

/// "src/a.rs:12", "src/a.rs:12:5" or "src/a.rs#L12" as the path and the line (from 1).
pub fn split_line(t: &str) -> (&str, Option<usize>) {
    if let Some((p, l)) = t.rsplit_once("#L") {
        return (p, l.split(['-', ',']).next().and_then(|n| n.parse().ok()));
    }
    let mut t = t;
    let mut line = None;
    while let Some((p, l)) = t.rsplit_once(':') {
        let Some(n) = l.split('-').next().and_then(|n| n.parse().ok()) else { break };
        line = Some(n);
        t = p;
    }
    (t, line)
}

#[test]
fn answers_become_blocks() {
    let src = "# Plan\n\nUse **bold** and `src/a.rs:3`, see [docs](https://x.y).\n\n- one\n  - two\n- [x] done\n\n3. three\n\n```rust\nfn a() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let b = parse(src, &|c| c.starts_with("src/").then(|| c.to_string()));
    let Block::Text(Kind::Head(_), h) = &b[0] else { panic!() };
    assert_eq!(h.text, "Plan");
    let Block::Text(Kind::Para, p) = &b[1] else { panic!() };
    assert_eq!(p.text, "Use bold and src/a.rs:3, see docs.");
    assert!(p.marks[0].1.bold && p.marks[1].1.code && p.marks[1].1.link);
    assert_eq!(p.links.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["src/a.rs:3", "https://x.y"]);
    let items: Vec<_> = b.iter().filter_map(|b| if let Block::Text(Kind::Item(d, m), r) = b { Some((*d, m.as_deref(), r.text.as_str())) } else { None }).collect();
    assert_eq!(items, [(0, Some(""), "one"), (1, Some(""), "two"), (0, Some("[x]"), "done"), (0, Some("3."), "three")]);
    assert!(b.iter().any(|b| matches!(b, Block::Code { lang, text, ink } if lang == "rust" && text == "fn a() {}" && !ink.is_empty())));
    assert!(b.iter().any(|b| matches!(b, Block::Table(r) if r.len() == 2 && r[1][1].text == "2")));
    assert_eq!(split_line("C:/a.rs:12:5"), ("C:/a.rs", Some(12)));
    assert_eq!(split_line("a.rs:3-9"), ("a.rs", Some(3)));
    assert_eq!(split_line("a.rs#L7"), ("a.rs", Some(7)));
    assert_eq!(split_line("C:/a.rs"), ("C:/a.rs", None));
}

#[test]
fn bare_addresses_are_links() {
    let of = |t: &str| urls(t).into_iter().map(|r| t[r].to_string()).collect::<Vec<_>>();
    assert_eq!(of("see https://a.b/c_d. (http://x.y/z), \"https://q.w\""), ["https://a.b/c_d", "http://x.y/z", "https://q.w"]);
    assert_eq!(of("https://en.wikipedia.org/wiki/Rust_(language) é https://"), ["https://en.wikipedia.org/wiki/Rust_(language)"]);
    let b = parse("**go** to https://a.b/c_d_e, or [here](https://x.y/z)", &|_| None);
    let Block::Text(_, r) = &b[0] else { panic!() };
    assert_eq!(r.links.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["https://a.b/c_d_e", "https://x.y/z"]);
    assert_eq!(split_line("file:///D:/a.ts#L3,5"), ("file:///D:/a.ts", Some(3)));
}

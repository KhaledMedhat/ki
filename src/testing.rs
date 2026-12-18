//! Tests in the project, found by reading test files and run in the terminal.

use std::path::Path;

/// One test: where it is and how its runner names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    /// Relative to the project, '/'-separated.
    pub file: String,
    pub row: usize,
    /// What the list shows.
    pub name: String,
    /// What the runner is given (Python: Class::name).
    pub id: String,
}

/// The tests in `files` (relative to `root`).
pub fn find(root: &Path, files: &[String]) -> Vec<Case> {
    files
        .iter()
        .filter(|f| is_test_file(f))
        .flat_map(|f| cases_in(f, &std::fs::read_to_string(root.join(f)).unwrap_or_default()))
        .collect()
}

fn is_test_file(f: &str) -> bool {
    let name = f.rsplit('/').next().unwrap_or(f);
    f.ends_with(".rs")
        || name.ends_with("_test.go")
        || (name.ends_with(".py") && (name.starts_with("test_") || name.ends_with("_test.py")))
        || [".test.", ".spec."].iter().any(|m| name.contains(m))
}

/// The tests in one file's text.
pub fn cases_in(file: &str, text: &str) -> Vec<Case> {
    let ext = file.rsplit('.').next().unwrap_or("");
    let mut out = vec![];
    let mut marked = false;
    let mut class: Option<String> = None;
    let case = |row, name: &str, id: String| Case { file: file.to_string(), row, name: name.to_string(), id };
    for (row, line) in text.lines().enumerate() {
        let t = line.trim_start();
        let ident = |s: &str| s.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>();
        match ext {
            "rs" => {
                if t.starts_with("#[test]") || t.starts_with("#[tokio::test") {
                    marked = true;
                } else if marked && !t.starts_with("#[") {
                    marked = false;
                    let rest = t.trim_start_matches("pub ").trim_start_matches("async ");
                    if let Some(r) = rest.strip_prefix("fn ") {
                        let n = ident(r);
                        out.push(case(row, &n, n.clone()));
                    }
                }
            }
            "go" => {
                if let Some(r) = t.strip_prefix("func Test") {
                    let n = format!("Test{}", ident(r));
                    out.push(case(row, &n, n.clone()));
                }
            }
            "py" => {
                if let Some(r) = line.strip_prefix("class ") {
                    class = Some(ident(r));
                } else if !line.starts_with(' ') && !line.starts_with('\t') && !t.is_empty() {
                    class = None;
                }
                let d = t.strip_prefix("async ").unwrap_or(t);
                if let Some(r) = d.strip_prefix("def test") {
                    let n = format!("test{}", ident(r));
                    let id = match (&class, line.len() > t.len()) {
                        (Some(c), true) => format!("{c}::{n}"),
                        _ => n.clone(),
                    };
                    out.push(case(row, &n, id));
                }
            }
            _ => {
                let call = ["test(", "it(", "test.only(", "it.only("].iter().find_map(|p| t.strip_prefix(p));
                if let Some(r) = call
                    && let Some(q) = r.chars().next().filter(|c| matches!(c, '\'' | '"' | '`'))
                    && let Some(end) = r[1..].find(q)
                {
                    let n = &r[1..1 + end];
                    out.push(case(row, n, n.to_string()));
                }
            }
        }
    }
    out
}

/// A shell argument in quotes.
fn q(s: &str) -> String {
    if cfg!(windows) {
        format!("'{}'", s.replace('\'', "''"))
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn regex_escape(s: &str) -> String {
    s.chars().fold(String::new(), |mut o, c| {
        if "\\.^$|?*+()[]{}".contains(c) {
            o.push('\\');
        }
        o.push(c);
        o
    })
}

/// What runs `c` in the terminal.
pub fn command(root: &Path, c: &Case) -> String {
    let ext = c.file.rsplit('.').next().unwrap_or("");
    match ext {
        "rs" => format!("cargo test {} -- --exact --nocapture", rust_path(root, c)),
        "go" => {
            let dir = c.file.rsplit_once('/').map_or(".".to_string(), |(d, _)| format!("./{d}"));
            format!("go test -run {} {dir}", q(&format!("^{}$", c.id)))
        }
        "py" => format!("python -m pytest {}", q(&format!("{}::{}", c.file, c.id))),
        _ => {
            let pkg = std::fs::read_to_string(root.join("package.json")).unwrap_or_default();
            let name = q(&regex_escape(&c.name));
            if pkg.contains("vitest") {
                format!("npx vitest run {} -t {name}", q(&c.file))
            } else if pkg.contains("jest") {
                format!("npx jest {} -t {name}", q(&c.file))
            } else {
                format!("node --test --test-name-pattern={name} {}", q(&c.file))
            }
        }
    }
}

/// A Rust test's full path (module::name) for `--exact`: the file's modules, then the
/// `mod` blocks around the test.
fn rust_path(root: &Path, c: &Case) -> String {
    let f = c.file.strip_prefix("src/").unwrap_or(&c.file);
    let f = f.trim_end_matches(".rs");
    let mut parts: Vec<&str> = f.split('/').filter(|p| !matches!(*p, "main" | "lib" | "mod")).collect();
    if c.file.starts_with("tests/") {
        parts.clear(); // each file in tests/ is its own crate
    }
    let text = std::fs::read_to_string(root.join(&c.file)).unwrap_or_default();
    // ponytail: the `mod name {` lines above the test, by indent; nested inline mods only.
    let mut mods: Vec<(usize, String)> = vec![];
    for line in text.lines().take(c.row) {
        let t = line.trim_start();
        let depth = line.len() - t.len();
        mods.retain(|(d, _)| *d < depth || t.is_empty());
        if let Some(r) = t.strip_prefix("mod ").or_else(|| t.strip_prefix("pub mod "))
            && r.trim_end().ends_with('{')
        {
            mods.push((depth, r.trim_end_matches('{').trim().to_string()));
        }
    }
    let mut v: Vec<String> = parts.into_iter().map(String::from).collect();
    v.extend(mods.into_iter().map(|m| m.1));
    v.push(c.id.clone());
    v.join("::")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_tests_in_each_language() {
        let rs = cases_in("src/a.rs", "mod tests {\n    #[test]\n    #[ignore]\n    fn adds() {}\n    fn helper() {}\n}\n");
        assert_eq!((rs[0].row, rs[0].id.as_str(), rs.len()), (3, "adds", 1));
        let go = cases_in("pkg/x_test.go", "func TestSum(t *testing.T) {\n}\nfunc helper() {}\n");
        assert_eq!(go[0].id, "TestSum");
        let py = cases_in("test_x.py", "def test_top():\n    pass\nclass TestK:\n    def test_in(self):\n        pass\n");
        assert_eq!(py.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["test_top", "TestK::test_in"]);
        let js = cases_in("a.test.ts", "describe('m', () => {\n  it(\"adds two\", () => {});\n  test(`b`, () => {});\n});\n");
        assert_eq!(js.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["adds two", "b"]);
        assert!(is_test_file("a/b.spec.js") && !is_test_file("a/b.js") && is_test_file("test_x.py"));
    }
}

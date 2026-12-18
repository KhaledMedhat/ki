//! Built-in language servers: which one serves a file, and getting it the first time.
//! A server already on PATH is used as it is; otherwise KI downloads it (with node or a Java
//! runtime when it needs one) into `%LOCALAPPDATA%\ki\servers`, once.

use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Server {
    pub name: &'static str,
    exts: &'static [&'static str],
    get: Get,
}

enum Get {
    /// `bin`.exe on PATH, else from the latest GitHub release asset whose name holds `asset`.
    Github {
        repo: &'static str,
        asset: &'static str,
        bin: &'static str,
        args: &'static [&'static str],
        /// The Linux asset (x86_64, aarch64; "" for none), for a remote machine.
        linux: (&'static str, &'static str),
    },
    /// npm packages, run with node: the `bin` script of package `pkgs[0]`, or a native
    /// program in them when `bin` ends in .exe.
    Npm {
        pkgs: &'static [&'static str],
        bin: &'static str,
        args: &'static [&'static str],
    },
    /// gopls, built with the Go toolchain.
    Go,
    /// Eclipse JDT LS, run with Java 21 or newer.
    Java,
}

const HTML_CSS_JSON: &[&str] = &["vscode-langservers-extracted"];

#[rustfmt::skip]
pub static SERVERS: &[Server] = &[
    Server { name: "rust-analyzer", exts: &["rs"], get: Get::Github { repo: "rust-lang/rust-analyzer", asset: "x86_64-pc-windows-msvc.zip", bin: "rust-analyzer", args: &[], linux: ("rust-analyzer-x86_64-unknown-linux-gnu.gz", "rust-analyzer-aarch64-unknown-linux-gnu.gz") } },
    Server { name: "clangd", exts: &["c", "h", "cpp", "cc", "cxx", "c++", "hpp", "hh", "hxx", "m", "mm"], get: Get::Github { repo: "clangd/clangd", asset: "clangd-windows-", bin: "clangd", args: &[], linux: ("clangd-linux-", "") } },
    Server { name: "TypeScript", exts: &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"], get: Get::Npm { pkgs: &["typescript"], bin: "tsc.exe", args: &["--lsp", "--stdio"] } },
    Server { name: "Pyright", exts: &["py", "pyi"], get: Get::Npm { pkgs: &["pyright"], bin: "pyright-langserver", args: &["--stdio"] } },
    Server { name: "gopls", exts: &["go"], get: Get::Go },
    Server { name: "Java", exts: &["java"], get: Get::Java },
    Server { name: "HTML", exts: &["html", "htm"], get: Get::Npm { pkgs: HTML_CSS_JSON, bin: "vscode-html-language-server", args: &["--stdio"] } },
    Server { name: "CSS", exts: &["css", "scss", "less"], get: Get::Npm { pkgs: HTML_CSS_JSON, bin: "vscode-css-language-server", args: &["--stdio"] } },
    Server { name: "JSON", exts: &["json", "jsonc"], get: Get::Npm { pkgs: HTML_CSS_JSON, bin: "vscode-json-language-server", args: &["--stdio"] } },
    Server { name: "YAML", exts: &["yaml", "yml"], get: Get::Npm { pkgs: &["yaml-language-server"], bin: "yaml-language-server", args: &["--stdio"] } },
    Server { name: "Bash", exts: &["sh", "bash"], get: Get::Npm { pkgs: &["bash-language-server"], bin: "bash-language-server", args: &["start"] } },
    Server { name: "Lua", exts: &["lua"], get: Get::Github { repo: "LuaLS/lua-language-server", asset: "win32-x64.zip", bin: "lua-language-server", args: &[], linux: ("linux-x64.tar.gz", "linux-arm64.tar.gz") } },
    Server { name: "Taplo", exts: &["toml"], get: Get::Github { repo: "tamasfe/taplo", asset: "taplo-windows-x86_64.zip", bin: "taplo", args: &["lsp", "stdio"], linux: ("taplo-linux-x86_64.gz", "taplo-linux-aarch64.gz") } },
    Server { name: "Marksman", exts: &["md", "markdown"], get: Get::Github { repo: "artempyanykh/marksman", asset: "marksman.exe", bin: "marksman", args: &["server"], linux: ("marksman-linux-x64", "marksman-linux-arm64") } },
];

fn ext(p: &Path) -> String {
    p.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// The server for a file, by its extension.
pub fn for_path(p: &Path) -> Option<&'static Server> {
    let e = ext(p);
    SERVERS.iter().find(|s| s.exts.contains(&e.as_str()))
}

/// The LSP language id of a file.
pub fn language_id(p: &Path) -> String {
    match ext(p).as_str() {
        "rs" => "rust",
        "h" | "c" => "c",
        "cpp" | "cc" | "cxx" | "c++" | "hpp" | "hh" | "hxx" => "cpp",
        "m" => "objective-c",
        "mm" => "objective-cpp",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "py" | "pyi" => "python",
        "htm" => "html",
        "yml" => "yaml",
        "sh" | "bash" => "shellscript",
        "md" => "markdown",
        e => return e.to_string(), // go, java, html, css, scss, less, json, jsonc, lua, toml
    }
    .into()
}

pub struct Cmd {
    pub program: PathBuf,
    pub args: Vec<String>,
}

fn home() -> PathBuf {
    crate::settings::data_dir().join("servers")
}

/// `name` as this system names programs (`name.exe` on Windows).
fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// KI downloads ready-made programs for Windows only so far.
fn windows_only(what: &str) -> Result<(), String> {
    if cfg!(windows) {
        Ok(())
    } else {
        Err(format!("install {what} and put it on PATH"))
    }
}

fn which(exe: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

impl Server {
    /// The folder KI keeps this server in.
    fn dir(&self) -> PathBuf {
        home().join(match &self.get {
            Get::Github { bin, .. } => bin,
            Get::Npm { pkgs, .. } => pkgs[0],
            Get::Go => "gopls",
            Get::Java => "jdtls",
        })
    }

    /// The file extensions it serves.
    pub fn exts(&self) -> &'static [&'static str] {
        self.exts
    }

    /// True when it is on PATH already (KI then never downloads it).
    pub fn on_path(&self) -> bool {
        match &self.get {
            Get::Github { bin, .. } => which(&exe(bin)).is_some(),
            Get::Go => which(&exe("gopls")).is_some(),
            _ => false,
        }
    }

    /// True when KI has downloaded it.
    pub fn downloaded(&self) -> bool {
        self.dir().join(".ok").is_file()
    }

    /// Deletes KI's download (servers sharing a package, like HTML, CSS and JSON, go together).
    pub fn remove(&self) -> Result<(), String> {
        std::fs::remove_dir_all(self.dir()).map_err(|e| e.to_string())
    }

    /// True when starting needs a download first.
    pub fn needs_download(&self) -> bool {
        let on_path = match &self.get {
            Get::Github { bin, .. } => which(&exe(bin)).is_some(),
            Get::Go => which(&exe("gopls")).is_some(),
            _ => false,
        };
        !on_path && !self.dir().join(".ok").is_file()
    }

    /// How to start the server, downloading it first if need be. Blocks: run it on a thread.
    /// For a folder in WSL or on an SSH host it runs there (see `remote_command`).
    pub fn command(&self, root: &Path) -> Result<Cmd, String> {
        if let Some(r) = crate::exthost::ensure_remote(root)? {
            return Ok(self.remote_command(&r, root));
        }
        let dir = self.dir();
        let strs = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        match &self.get {
            Get::Github {
                repo,
                asset,
                bin,
                args,
                ..
            } => {
                let exe = exe(bin);
                let program = match which(&exe) {
                    Some(p) => p,
                    None => {
                        windows_only(bin)?;
                        install(&dir, |d| {
                            let url = github_asset(repo, asset)?;
                            if url.ends_with(".exe") {
                                fetch(&url, &d.join(&exe))
                            } else {
                                let file = d.join("download");
                                fetch(&url, &file)?;
                                unpack(&file, d)?;
                                let _ = std::fs::remove_file(file);
                                Ok(())
                            }
                        })?;
                        find(&dir, &exe).ok_or(format!("{exe} missing from the download"))?
                    }
                };
                Ok(Cmd {
                    program,
                    args: strs(args),
                })
            }
            Get::Npm { pkgs, bin, args } => {
                let node = node()?;
                install(&dir, |d| {
                    let npm = node
                        .parent()
                        .unwrap_or(Path::new(""))
                        .join(if cfg!(windows) { "node_modules/npm/bin/npm-cli.js" } else { "../lib/node_modules/npm/bin/npm-cli.js" });
                    // Packages' install scripts run `node`: KI's own when the machine has none.
                    let mut path = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect::<Vec<_>>();
                    path.insert(0, node.parent().unwrap_or(Path::new("")).to_path_buf());
                    run(Command::new(&node)
                        .env("PATH", std::env::join_paths(path).unwrap_or_default())
                        .arg(npm)
                        .args(["install", "--no-audit", "--no-fund", "--prefix"])
                        .arg(d)
                        .args(*pkgs))
                })?;
                // TypeScript 7 is native and speaks LSP itself.
                if bin.ends_with(".exe") {
                    return Ok(Cmd {
                        program: find(&dir, bin)
                            .ok_or(format!("{bin} missing from the download"))?,
                        args: strs(args),
                    });
                }
                let mut a = vec![npm_bin(&dir, pkgs[0], bin)?.to_string_lossy().into_owned()];
                a.extend(strs(args));
                Ok(Cmd {
                    program: node,
                    args: a,
                })
            }
            Get::Go => {
                let program = match which(&exe("gopls")) {
                    Some(p) => p,
                    None => {
                        let go =
                            which(&exe("go")).ok_or("Go code needs the Go toolchain (go.dev/dl)")?;
                        install(&dir, |d| {
                            run(Command::new(&go)
                                .args(["install", "golang.org/x/tools/gopls@latest"])
                                .env("GOBIN", d))
                        })?;
                        dir.join(exe("gopls"))
                    }
                };
                Ok(Cmd {
                    program,
                    args: vec![],
                })
            }
            Get::Java => {
                let java = java()?;
                install(&dir, |d| {
                    let file = d.join("download");
                    fetch(
                        "https://download.eclipse.org/jdtls/snapshots/jdt-language-server-latest.tar.gz",
                        &file,
                    )?;
                    unpack(&file, d)?;
                    let _ = std::fs::remove_file(file);
                    Ok(())
                })?;
                let launcher = std::fs::read_dir(dir.join("plugins"))
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| {
                        let n = p.file_name().unwrap_or_default().to_string_lossy();
                        n.starts_with("org.eclipse.equinox.launcher_") && n.ends_with(".jar")
                    })
                    .ok_or("jdtls launcher missing")?;
                // One workspace folder per project, as jdtls wants.
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                root.hash(&mut h);
                let data = home().join("jdtls-data").join(format!("{:x}", h.finish()));
                let mut args = strs(&[
                    "-Declipse.application=org.eclipse.jdt.ls.core.id1",
                    "-Dosgi.bundles.defaultStartLevel=4",
                    "-Declipse.product=org.eclipse.jdt.ls.core.product",
                    "-Xmx1G",
                    "--add-modules=ALL-SYSTEM",
                    "--add-opens",
                    "java.base/java.util=ALL-UNNAMED",
                    "--add-opens",
                    "java.base/java.lang=ALL-UNNAMED",
                ]);
                let s = |p: PathBuf| p.to_string_lossy().into_owned();
                args.extend([
                    "-jar".into(),
                    s(launcher),
                    "-configuration".into(),
                    s(dir.join("config_win")),
                    "-data".into(),
                    s(data),
                ]);
                Ok(Cmd {
                    program: java,
                    args,
                })
            }
        }
    }
}

impl Server {
    /// How to start it on the folder's remote machine: one sh script that gets its Linux build
    /// there once (into `~/.ki/servers`, unless one is on PATH; npm servers with that machine's
    /// Node, else a Node of KI's own), writing progress to stderr, then runs it on the pipe.
    fn remote_command(&self, r: &crate::exthost::Remote, root: &Path) -> Cmd {
        let q = crate::exthost::sh_quote;
        let name = self.dir().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let args = |a: &[&str]| a.iter().map(|x| q(x)).collect::<Vec<_>>().join(" ");
        let missing = format!("echo {} >&2; exit 1", q(&format!("KI can't get {} for this machine", self.name)));
        let (get, run) = match &self.get {
            Get::Github { repo, bin, args: a, linux, .. } => (
                format!(
                    r#"b=$(command -v {bin} 2>/dev/null || true)
if [ -z "$b" ]; then
  if [ ! -f "$d/.ok" ]; then
    (
      set -e
      case "$(uname -m)" in x86_64) p={x64};; aarch64|arm64) p={arm};; *) p=;; esac
      [ -n "$p" ] || {{ {missing}; }}
      u=$(dl https://api.github.com/repos/{repo}/releases/latest | grep -o '"browser_download_url": *"[^"]*' | sed 's/.*"//' | grep -F "$p" | grep -v -e indexing -e sha256 | head -1)
      # The API turns away shared addresses (codespaces) with 403; the asset's own link still works.
      [ -n "$u" ] || u=https://github.com/{repo}/releases/latest/download/$p
      rm -rf "$d"; mkdir -p "$d"; cd "$d"
      dl "$u" > dl
      case "$u" in
        *.tar.gz) tar xzf dl;;
        *.zip) python3 -c 'import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extractall(".")' dl;;
        *.gz) gunzip -c dl > {bin};;
        *) mv dl {bin};;
      esac
      rm -f dl
      touch .ok
    ) >&2 </dev/null
    [ $? = 0 ] || exit 1
  fi
  b=$(find "$d" -type f -name {bin} | head -1)
  chmod +x "$b"
fi"#,
                    x64 = q(linux.0),
                    arm = q(linux.1),
                ),
                format!(r#"exec "$b" {}"#, args(a)),
            ),
            Get::Npm { pkgs, bin, args: a } => (
                format!(
                    r#"if ! command -v node >/dev/null 2>&1 || ! command -v npm >/dev/null 2>&1; then
  n="$HOME/.ki/servers/node"
  if [ ! -x "$n/bin/node" ]; then
    (
      set -e
      case "$(uname -m)" in x86_64) a=x64;; aarch64|arm64) a=arm64;; *) {missing};; esac
      v=$(dl https://nodejs.org/dist/index.json | grep '"lts":"' | head -1 | sed 's/.*"version":"\([^"]*\)".*/\1/')
      rm -rf "$n"; mkdir -p "$n"
      dl "https://nodejs.org/dist/$v/node-$v-linux-$a.tar.gz" | tar xz -C "$n" --strip-components=1
    ) >&2 </dev/null
    [ $? = 0 ] || exit 1
  fi
  PATH="$n/bin:$PATH"; export PATH
fi
if [ ! -f "$d/.ok" ]; then
  (
    set -e
    rm -rf "$d"; mkdir -p "$d"
    npm install --no-audit --no-fund --prefix "$d" {pkgs}
    touch "$d/.ok"
  ) >&2 </dev/null
  [ $? = 0 ] || exit 1
fi"#,
                    pkgs = args(pkgs),
                ),
                format!(r#"exec "$d/node_modules/.bin/{}" {}"#, bin.trim_end_matches(".exe"), args(a)),
            ),
            Get::Go => (
                format!(
                    r#"b=$(command -v gopls 2>/dev/null || true)
[ -n "$b" ] || b="$d/gopls"
if [ ! -x "$b" ]; then
  (
    set -e
    command -v go >/dev/null 2>&1 || {{ echo "Go code needs the Go toolchain on this machine (go.dev/dl)" >&2; exit 1; }}
    GOBIN="$d" go install golang.org/x/tools/gopls@latest
  ) >&2 </dev/null
  [ $? = 0 ] || exit 1
fi"#
                ),
                r#"exec "$b""#.to_string(),
            ),
            Get::Java => {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                root.hash(&mut h);
                (
                    format!(
                        r#"command -v java >/dev/null 2>&1 || {{ echo "Java code needs Java 21 or newer on this machine" >&2; exit 1; }}
if [ ! -f "$d/.ok" ]; then
  (
    set -e
    rm -rf "$d"; mkdir -p "$d"
    dl https://download.eclipse.org/jdtls/snapshots/jdt-language-server-latest.tar.gz | tar xz -C "$d"
    touch "$d/.ok"
  ) >&2 </dev/null
  [ $? = 0 ] || exit 1
fi
j=$(ls "$d"/plugins/org.eclipse.equinox.launcher_*.jar | head -1)"#
                    ),
                    format!(
                        r#"exec java -Declipse.application=org.eclipse.jdt.ls.core.id1 -Dosgi.bundles.defaultStartLevel=4 -Declipse.product=org.eclipse.jdt.ls.core.product -Xmx1G --add-modules=ALL-SYSTEM --add-opens java.base/java.util=ALL-UNNAMED --add-opens java.base/java.lang=ALL-UNNAMED -jar "$j" -configuration "$d/config_linux" -data "$HOME/.ki/data/jdtls/{:x}""#,
                        h.finish()
                    ),
                )
            }
        };
        let script = format!(
            // Marksman is .NET, which stops without libicu (not on a fresh Ubuntu) unless told
            // to do without; nothing else reads this.
            r#"export DOTNET_SYSTEM_GLOBALIZATION_INVARIANT=1
dl() {{ if command -v curl >/dev/null 2>&1; then curl -fsSL "$1"; else wget -qO- "$1"; fi; }}
d="$HOME/.ki/servers/{name}"
mkdir -p "$d"
{get}
cd {root} 2>/dev/null
{run}"#,
            root = q(&r.there(&root.to_string_lossy())),
        );
        let c = r.command(&script);
        Cmd {
            program: PathBuf::from(c.get_program()),
            args: c.get_args().map(|a| a.to_string_lossy().into_owned()).collect(),
        }
    }
}

/// CodeLLDB's debug adapter (Rust, C, C++), downloaded once with its own LLDB.
pub fn codelldb() -> Result<PathBuf, String> {
    let dir = home().join("codelldb");
    windows_only("CodeLLDB")?;
    install(&dir, |d| {
        let url = github_asset("vadimcn/codelldb", "win32-x64.vsix")?;
        let f = d.join("codelldb.zip");
        fetch(&url, &f)?;
        unpack(&f, d)?;
        let _ = std::fs::remove_file(f);
        Ok(())
    })?;
    find(&dir, &exe("codelldb")).ok_or_else(|| "the CodeLLDB download has no codelldb.exe".into())
}

/// The VS Code release whose extension host KI runs. Pinned: the host's protocol numbers its
/// services by their order in this release, and `exthost_ids.txt` lists them.
pub const EXTHOST_VERSION: &str = "1.143.17232";

/// VS Code's extension host with its own Node (VSCodium's MIT server build), downloaded once.
pub fn exthost() -> Result<PathBuf, String> {
    let dir = home().join(format!("exthost-{EXTHOST_VERSION}"));
    windows_only("the extension host")?;
    install(&dir, |d| {
        let url = format!(
            "https://github.com/VSCodium/vscodium/releases/download/{v}/vscodium-reh-win32-x64-{v}.tar.gz",
            v = EXTHOST_VERSION
        );
        let f = d.join("host.tar.gz");
        fetch(&url, &f)?;
        unpack(&f, d)?;
        let _ = std::fs::remove_file(f);
        Ok(())
    })?;
    Ok(dir)
}

/// GitHub Copilot's language server (npm), run with Node: the command to start it.
pub fn copilot() -> Result<Cmd, String> {
    let node = node()?;
    let dir = home().join("copilot");
    install(&dir, |d| {
        let npm = node
            .parent()
            .unwrap_or(Path::new(""))
            .join(if cfg!(windows) { "node_modules/npm/bin/npm-cli.js" } else { "../lib/node_modules/npm/bin/npm-cli.js" });
        // Its native builds are optional: KI runs the JavaScript one.
        run(Command::new(&node).arg(npm).args(["install", "--no-audit", "--no-fund", "--omit=optional", "--prefix"]).arg(d).arg("@github/copilot-language-server"))
    })?;
    let js = dir.join("node_modules").join("@github").join("copilot-language-server").join("dist").join("language-server.js");
    if !js.is_file() {
        return Err("the Copilot download has no language-server.js".into());
    }
    Ok(Cmd { program: node, args: vec![js.to_string_lossy().into_owned(), "--stdio".into()] })
}

pub fn copilot_ready() -> bool {
    home().join("copilot").join(".ok").is_file()
}

/// Microsoft's JavaScript debugger (vscode-js-debug's DAP server), downloaded once:
/// node.exe and the path of dapDebugServer.js.
pub fn js_debug() -> Result<(PathBuf, PathBuf), String> {
    let node = node()?;
    let dir = home().join("js-debug");
    install(&dir, |d| {
        let url = github_asset("microsoft/vscode-js-debug", "js-debug-dap-v")?;
        let f = d.join("js-debug.tar.gz");
        fetch(&url, &f)?;
        unpack(&f, d)?;
        let _ = std::fs::remove_file(f);
        Ok(())
    })?;
    let server = find(&dir, "dapDebugServer.js").ok_or("the js-debug download has no dapDebugServer.js")?;
    Ok((node, server))
}

pub fn js_debug_ready() -> bool {
    home().join("js-debug").join(".ok").is_file()
}

/// Deletes the CodeLLDB download.
pub fn remove_codelldb() -> Result<(), String> {
    std::fs::remove_dir_all(home().join("codelldb")).map_err(|e| e.to_string())
}

/// True once CodeLLDB is on disk (so starting needs no download).
pub fn codelldb_ready() -> bool {
    home().join("codelldb").join(".ok").is_file()
}

/// Fills `dir` with `work` unless an earlier run finished it.
fn install(dir: &Path, work: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let ok = dir.join(".ok");
    if ok.is_file() {
        return Ok(());
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    work(dir)?;
    std::fs::write(ok, "").map_err(|e| e.to_string())
}

/// node.exe: on PATH, else KI's own copy of the current LTS.
fn node() -> Result<PathBuf, String> {
    if let Some(p) = which(&exe("node")) {
        return Ok(p);
    }
    windows_only("Node.js")?;
    let dir = home().join("node");
    install(&dir, |d| {
        let index: serde_json::Value =
            serde_json::from_str(&fetch_text("https://nodejs.org/dist/index.json")?)
                .map_err(|e| e.to_string())?;
        let v = index
            .as_array()
            .and_then(|a| a.iter().find(|r| r["lts"].is_string()))
            .and_then(|r| r["version"].as_str())
            .ok_or("no Node.js release found")?;
        let file = d.join("node.zip");
        fetch(
            &format!("https://nodejs.org/dist/{v}/node-{v}-win-x64.zip"),
            &file,
        )?;
        unpack(&file, d)?;
        let _ = std::fs::remove_file(file);
        Ok(())
    })?;
    find(&dir, "node.exe").ok_or("node.exe missing from the download".into())
}

/// java.exe 21 or newer: on PATH, else KI's own Temurin runtime.
fn java() -> Result<PathBuf, String> {
    if let Some(p) = which(&exe("java")) {
        let out = quiet(Command::new(&p).arg("-version")).output();
        let text = out.map(|o| String::from_utf8_lossy(&o.stderr).into_owned());
        if text.is_ok_and(|t| java_major(&t) >= 21) {
            return Ok(p);
        }
    }
    windows_only("Java 21")?;
    let dir = home().join("jre");
    install(&dir, |d| {
        let file = d.join("jre.zip");
        fetch(
            "https://api.adoptium.net/v3/binary/latest/21/ga/windows/x64/jre/hotspot/normal/eclipse",
            &file,
        )?;
        unpack(&file, d)?;
        let _ = std::fs::remove_file(file);
        Ok(())
    })?;
    find(&dir, "java.exe").ok_or("java.exe missing from the download".into())
}

/// The major version in `java -version` output (`"21.0.2"`, or `"1.8.0"` for 8).
fn java_major(text: &str) -> u32 {
    let v = text.split('"').nth(1).unwrap_or("");
    let mut parts = v.split('.').filter_map(|p| p.parse::<u32>().ok());
    match parts.next() {
        Some(1) => parts.next().unwrap_or(0),
        Some(n) => n,
        None => 0,
    }
}

/// The script `bin` of package `pkg`, from its package.json.
fn npm_bin(dir: &Path, pkg: &str, bin: &str) -> Result<PathBuf, String> {
    let root = dir.join("node_modules").join(pkg);
    let json: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("package.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let rel = json["bin"][bin]
        .as_str()
        .or(json["bin"].as_str())
        .ok_or(format!("{pkg} has no {bin}"))?;
    Ok(root.join(rel))
}

/// The download link of the latest release asset whose name holds `part`.
fn github_asset(repo: &str, part: &str) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_str(&fetch_text(&format!(
        "https://api.github.com/repos/{repo}/releases/latest"
    ))?)
    .map_err(|e| e.to_string())?;
    v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["name"].as_str().is_some_and(|n| n.contains(part)))
        .and_then(|a| a["browser_download_url"].as_str())
        .map(str::to_string)
        .ok_or(format!("no {part} in {repo}'s latest release"))
}

/// Windows' own curl and tar (not Git's, which may come first on PATH); elsewhere, PATH's.
fn system(name: &str) -> PathBuf {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into());
        Path::new(&root).join("System32").join(exe(name))
    } else {
        PathBuf::from(name)
    }
}

/// No console window for `cmd` (KI has none of its own to share).
fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let out = quiet(cmd).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(err
        .lines()
        .rfind(|l| !l.trim().is_empty())
        .unwrap_or("failed")
        .trim()
        .into())
}

pub(crate) fn fetch(url: &str, to: &Path) -> Result<(), String> {
    run(Command::new(system("curl"))
        .args(["-fsSL", "--retry", "2", "-o"])
        .arg(to)
        .arg(url))
    .map_err(|e| format!("download failed: {e}"))
}

pub(crate) fn fetch_text(url: &str) -> Result<String, String> {
    let out = quiet(Command::new(system("curl")).args(["-fsSL", url]))
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("could not reach {url}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub(crate) fn unpack(file: &Path, dir: &Path) -> Result<(), String> {
    run(Command::new(system("tar"))
        .arg("-xf")
        .arg(file)
        .arg("-C")
        .arg(dir))
}

/// The first file called `name` under `dir`.
fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(d).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_find_their_server() {
        let name = |f: &str| for_path(Path::new(f)).map(|s| s.name);
        assert_eq!(name("a/main.rs"), Some("rust-analyzer"));
        assert_eq!(name("App.TSX"), Some("TypeScript"));
        assert_eq!(name("x.hpp"), Some("clangd"));
        assert_eq!(name("notes.txt"), None);
        assert_eq!(language_id(Path::new("a.tsx")), "typescriptreact");
        assert_eq!(language_id(Path::new("a.go")), "go");
    }

    #[test]
    fn java_versions() {
        assert_eq!(java_major(r#"openjdk version "21.0.2" 2024-01-16"#), 21);
        assert_eq!(java_major(r#"java version "1.8.0_391""#), 8);
        assert_eq!(java_major("nonsense"), 0);
    }
}

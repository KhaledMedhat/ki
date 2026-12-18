//! Updating KI from the project's GitHub releases.

/// Where releases come from. Updates are found only while its releases are public.
const REPO: &str = "KhaledMedhat/ki";

/// True if release tag `tag` ("v0.2.0") is newer than version `now` ("0.1.0").
pub fn newer(tag: &str, now: &str) -> bool {
    let v = |s: &str| -> Vec<u32> {
        s.trim_start_matches('v')
            .split(['.', '-'])
            .map_while(|p| p.parse().ok())
            .collect()
    };
    v(tag) > v(now)
}

/// The latest release, if it is newer than this KI: (tag, download URL of ki.exe).
pub fn check() -> Result<Option<(String, String)>, String> {
    if !cfg!(windows) {
        return Err("on this system, get new versions from the releases page".into());
    }
    let text = crate::servers::fetch_text(&format!("https://api.github.com/repos/{REPO}/releases/latest"))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().ok_or("no releases yet")?.to_string();
    if !newer(&tag, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let url = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("ki.exe")))
        .and_then(|a| a["browser_download_url"].as_str())
        .ok_or("the release has no ki.exe")?;
    Ok(Some((tag, url.to_string())))
}

/// Downloads the new ki.exe and puts it in place of this one (Windows lets a running
/// program be renamed, not overwritten). It takes over at the next start.
pub fn apply(url: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let new = exe.with_file_name("ki.new.exe");
    crate::servers::fetch(url, &new)?;
    let old = exe.with_file_name("ki.old.exe");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).map_err(|e| format!("could not move the old KI aside: {e}"))?;
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe); // put it back
        return Err(format!("could not put the new KI in place: {e}"));
    }
    Ok(())
}

/// True once after KI was updated: this version differs from the one that ran last
/// (a fresh install only notes its version).
pub fn just_updated() -> bool {
    let f = crate::settings::config_dir().join("last-version.txt");
    let before = std::fs::read_to_string(&f).ok();
    let now = env!("CARGO_PKG_VERSION");
    let _ = std::fs::create_dir_all(crate::settings::config_dir());
    let _ = std::fs::write(&f, now);
    before.is_some_and(|b| b.trim() != now)
}

/// This version's release notes from GitHub, written to a markdown file to show.
pub fn notes() -> Result<std::path::PathBuf, String> {
    let v = env!("CARGO_PKG_VERSION");
    let text = crate::servers::fetch_text(&format!("https://api.github.com/repos/{REPO}/releases/tags/v{v}"))?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let body = clean_notes(json["body"].as_str().unwrap_or_default());
    let body = if body.trim().is_empty() { "Fixes and improvements.".to_string() } else { body };
    let dir = crate::settings::config_dir().join("whats-new");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let f = dir.join(format!("What's new in KI {v}.md"));
    std::fs::write(&f, format!("# What's new in KI {v}\n\n{}\n", body.replace("\r\n", "\n"))).map_err(|e| e.to_string())?;
    Ok(f)
}

/// Release notes as the app shows them: what changed only. GitHub's generated parts
/// (who did it, pull request links, new contributors, the changelog link) are left out.
fn clean_notes(body: &str) -> String {
    let mut out = vec![];
    let mut skip = false;
    for line in body.lines() {
        let l = line.trim();
        if l.starts_with('#') {
            let h = l.trim_start_matches('#').trim().to_lowercase();
            skip = h.contains("contributor");
            if h == "what's changed" || skip {
                continue;
            }
        }
        if skip || l.starts_with("**Full Changelog**") || l.contains("made their first contribution") {
            continue;
        }
        // "- Fix X by @someone in https://…/pull/1" -> "- Fix X"
        let mut t = line.to_string();
        if let Some(i) = t.find(" by @") {
            t.truncate(i);
        }
        let t: Vec<&str> = t.split(' ').filter(|w| !w.starts_with("http://") && !w.starts_with("https://") && !w.starts_with('@')).collect();
        let t = t.join(" ").trim_end().to_string();
        if t.trim().is_empty() && out.last().is_none_or(|p: &String| p.is_empty()) {
            continue;
        }
        out.push(t);
    }
    out.join("\n").trim().to_string()
}

/// Removes what the last update left behind.
pub fn cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_file_name("ki.old.exe"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_keep_only_the_changes() {
        let body = "## What's Changed\n* macOS: draw text by @pavly-remon in https://github.com/x/ki/pull/1\n\n## New Contributors\n* @pavly-remon made their first contribution in https://github.com/x/ki/pull/1\n\n**Full Changelog**: https://github.com/x/ki/compare/a...b";
        assert_eq!(clean_notes(body), "* macOS: draw text");
        assert_eq!(clean_notes("### Added\n- Copilot\n### Fixed\n- Crash"), "### Added\n- Copilot\n### Fixed\n- Crash");
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("v0.2.0", "0.1.0"));
        assert!(newer("v0.10.0", "0.9.3"));
        assert!(!newer("v0.1.0", "0.1.0"));
        assert!(!newer("v0.0.9", "0.1.0"));
        assert!(newer("1.0", "0.9.9"));
    }
}

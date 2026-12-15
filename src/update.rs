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
    fn versions_compare_by_number() {
        assert!(newer("v0.2.0", "0.1.0"));
        assert!(newer("v0.10.0", "0.9.3"));
        assert!(!newer("v0.1.0", "0.1.0"));
        assert!(!newer("v0.0.9", "0.1.0"));
        assert!(newer("1.0", "0.9.9"));
    }
}

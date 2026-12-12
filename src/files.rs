//! What the file tree does to files: create, rename, move, copy and delete (to the
//! Recycle Bin / Trash, so it can be undone there).

use std::path::{Path, PathBuf};

/// A name a user typed is one plain file name: not empty, no folders, no `..`.
fn check_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err("type a name".into());
    }
    if name.contains(['/', '\\']) && !name.split(['/', '\\']).all(|p| !p.is_empty() && p != "..") {
        return Err(format!("{name} is not a valid name"));
    }
    if name.contains(['<', '>', ':', '"', '|', '?', '*']) {
        return Err("a name can't hold < > : \" | ? *".into());
    }
    Ok(name)
}

/// Makes a new empty file (or folder) `name` in `dir`. `a/b.rs` makes the folders too.
pub fn create(dir: &Path, name: &str, folder: bool) -> Result<PathBuf, String> {
    let path = dir.join(check_name(name)?);
    if path.exists() {
        return Err(format!("{} already exists", name.trim()));
    }
    if folder {
        std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    } else {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        std::fs::File::create_new(&path).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// Renames `path` to `name` in the same folder.
pub fn rename(path: &Path, name: &str) -> Result<PathBuf, String> {
    let name = check_name(name)?;
    if name.contains(['/', '\\']) {
        return Err("a new name can't hold folders; drag the file to move it".into());
    }
    let to = path.with_file_name(name);
    if to == path {
        return Ok(to);
    }
    // A change of case only is the same file on Windows and macOS, so exists() is true.
    let same = to.to_string_lossy().eq_ignore_ascii_case(&path.to_string_lossy());
    if to.exists() && !same {
        return Err(format!("{name} already exists"));
    }
    std::fs::rename(path, &to).map_err(|e| e.to_string())?;
    Ok(to)
}

/// A free name for `name` in `dir`: `a.rs`, else `a copy.rs`, `a copy 2.rs`, ...
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{stem} copy{ext}") } else { format!("{stem} copy {n}{ext}") }))
        .find(|p| !p.exists())
        .unwrap()
}

/// True if `inner` is `outer` or inside it.
fn within(inner: &Path, outer: &Path) -> bool {
    inner.starts_with(outer)
}

/// Moves `from` into folder `dir`, keeping its name. Returns where it went.
pub fn move_into(from: &Path, dir: &Path) -> Result<PathBuf, String> {
    let name = from.file_name().ok_or("nothing to move")?;
    if within(dir, from) {
        return Err("a folder can't go inside itself".into());
    }
    let to = dir.join(name);
    if to == from {
        return Ok(to);
    }
    if to.exists() {
        return Err(format!("{} already exists there", name.to_string_lossy()));
    }
    std::fs::rename(from, &to).or_else(|_| {
        // Another drive: copy, then remove the original.
        copy_all(from, &to)?;
        if from.is_dir() { std::fs::remove_dir_all(from) } else { std::fs::remove_file(from) }
    })
    .map_err(|e| e.to_string())?;
    Ok(to)
}

/// Copies `from` into folder `dir`; a name already taken gets " copy". Returns the copy.
pub fn copy_into(from: &Path, dir: &Path) -> Result<PathBuf, String> {
    let name = from.file_name().ok_or("nothing to copy")?.to_string_lossy().into_owned();
    if from.is_dir() && within(dir, from) {
        return Err("a folder can't be copied inside itself".into());
    }
    let to = free_name(dir, &name);
    copy_all(from, &to).map_err(|e| e.to_string())?;
    Ok(to)
}

fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_all(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// Sends `path` to the Recycle Bin (Trash on macOS and Linux).
pub fn delete(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| e.to_string())
}

/// `path` with its `old` prefix swapped for `new` (for open tabs after a rename or move).
pub fn moved(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    path.strip_prefix(old).ok().map(|rest| if rest.as_os_str().is_empty() { new.to_path_buf() } else { new.join(rest) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_rename_copy_move_delete() {
        let root = std::env::temp_dir().join(format!("ki-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let a = create(&root, "a.rs", false).unwrap();
        assert!(create(&root, "a.rs", false).is_err());
        assert!(create(&root, "../x", false).is_err());
        let sub = create(&root, "src/deep", true).unwrap();
        assert!(sub.is_dir());
        let b = rename(&a, "b.rs").unwrap();
        assert!(b.is_file() && !a.exists());
        let c1 = copy_into(&b, &root).unwrap();
        let c2 = copy_into(&b, &root).unwrap();
        assert_eq!(c1.file_name().unwrap(), "b copy.rs");
        assert_eq!(c2.file_name().unwrap(), "b copy 2.rs");
        let src = root.join("src");
        assert!(move_into(&src, &sub).is_err(), "into itself");
        let m = move_into(&b, &sub).unwrap();
        assert_eq!(m, sub.join("b.rs"));
        assert_eq!(moved(&m, &src, &root.join("lib")), Some(root.join("lib").join("deep").join("b.rs")));
        let copied = copy_into(&src, &root).unwrap();
        assert!(copied.join("deep").join("b.rs").is_file());
        // delete() is left out: it would fill the real Recycle Bin.
        let _ = std::fs::remove_dir_all(&root);
    }
}

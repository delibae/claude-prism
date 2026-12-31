//! Validation for path fragments that arrive over IPC and are joined onto a
//! base directory or passed to an external program.

use std::path::{Component, Path};

/// Accept only a single, ordinary path segment: no separators, no `.`/`..`,
/// no drive or root prefixes, no NUL, and no leading `-` (which an external
/// program would read as an option).
pub(crate) fn validate_path_segment(segment: &str, what: &str) -> Result<(), String> {
    let invalid = || format!("Invalid {}: {:?}", what, segment);
    if segment.is_empty()
        || segment.starts_with('-')
        || segment.contains(['/', '\\', '\0'])
        || segment.trim() != segment
    {
        return Err(invalid());
    }
    let mut components = Path::new(segment).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(only)), None) if only == std::ffi::OsStr::new(segment) => Ok(()),
        _ => Err(invalid()),
    }
}

/// Accept a relative path made only of ordinary segments (sub-folders are
/// allowed), none of which starts with `-`.
pub(crate) fn validate_relative_path(path: &str, what: &str) -> Result<(), String> {
    let invalid = || format!("Invalid {}: {:?}", what, path);
    if path.is_empty() || path.contains('\0') {
        return Err(invalid());
    }
    let mut count = 0;
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => {
                if part.to_string_lossy().starts_with('-') {
                    return Err(invalid());
                }
                count += 1;
            }
            // A leading `./` is harmless and keeps the path relative.
            Component::CurDir => {}
            _ => return Err(invalid()),
        }
    }
    if count == 0 {
        return Err(invalid());
    }
    Ok(())
}

/// Confirm that `path` (which must exist) resolves to a location inside
/// `base` once symlinks are followed.
pub(crate) fn ensure_within(base: &Path, path: &Path, what: &str) -> Result<(), String> {
    let base_canon = base
        .canonicalize()
        .map_err(|e| format!("Failed to resolve {}: {}", base.display(), e))?;
    let path_canon = path
        .canonicalize()
        .map_err(|e| format!("Failed to resolve {}: {}", path.display(), e))?;
    if path_canon.starts_with(&base_canon) {
        Ok(())
    } else {
        Err(format!(
            "Refusing to access {} outside {}",
            what,
            base.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_accepts_ordinary_names() {
        for name in ["review", "my-command", "skill_v2", "논문", "a.b"] {
            assert!(validate_path_segment(name, "name").is_ok(), "{name}");
        }
    }

    #[test]
    fn segment_rejects_traversal_and_separators() {
        for name in [
            "", ".", "..", "../x", "a/b", "a\\b", "/etc", "..\\x", "a\0b", "-rf", " x", "x ",
        ] {
            assert!(validate_path_segment(name, "name").is_err(), "{name:?}");
        }
    }

    #[test]
    fn relative_path_accepts_nested_files() {
        for path in ["main.tex", "chapters/intro.tex", "a/b/c.tex", "./main.tex"] {
            assert!(validate_relative_path(path, "file").is_ok(), "{path}");
        }
    }

    #[test]
    fn relative_path_rejects_escapes_and_options() {
        for path in [
            "",
            "../main.tex",
            "a/../../b.tex",
            "/etc/passwd",
            "-shell-escape",
            "sub/-output-directory=x.tex",
            ".",
            "a\0b",
        ] {
            assert!(validate_relative_path(path, "file").is_err(), "{path:?}");
        }
    }

    #[test]
    fn ensure_within_follows_symlinks() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let base = tmp.path().join("base");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(base.join("inner")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&outside).map_err(|e| e.to_string())?;

        assert!(ensure_within(&base, &base.join("inner"), "folder").is_ok());
        assert!(ensure_within(&base, &outside, "folder").is_err());

        #[cfg(unix)]
        {
            let link = base.join("link");
            std::os::unix::fs::symlink(&outside, &link).map_err(|e| e.to_string())?;
            assert!(ensure_within(&base, &link, "folder").is_err());
        }
        Ok(())
    }
}

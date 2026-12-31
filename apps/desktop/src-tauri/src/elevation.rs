//! Helpers for the rare case where the app must fix directory ownership with
//! administrator privileges (e.g. `~/.local` created by `sudo pip`).
//!
//! The command is run as root, so nothing may be interpolated into it
//! unquoted: every dynamic value goes through [`sh_quote`], and the finished
//! shell command is handed to AppleScript as an argument (`item 1 of argv`)
//! instead of being spliced into AppleScript source.

use std::path::{Path, PathBuf};

/// Quote a value for a POSIX shell so it is always a single literal word.
pub(crate) fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// The account that should own the repaired directories.
fn current_user() -> Result<String, String> {
    let user = std::env::var("USER").unwrap_or_default();
    let valid = !user.is_empty()
        && !user.starts_with('-')
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'));
    if valid {
        Ok(user)
    } else {
        Err("Could not determine the current user name".to_string())
    }
}

/// Build `mkdir -p -- <dirs…> && chown -R -- <user> <owned_root>` with every
/// dynamic value shell-quoted.
pub(crate) fn build_mkdir_chown_script(dirs: &[PathBuf], user: &str, owned_root: &Path) -> String {
    let dirs_list = dirs
        .iter()
        .map(|dir| sh_quote(&dir.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "mkdir -p -- {} && chown -R -- {} {}",
        dirs_list,
        sh_quote(user),
        sh_quote(&owned_root.to_string_lossy())
    )
}

/// Arguments for `osascript` that run `script` as root. The script travels
/// as an argument, so AppleScript never parses it as source.
fn osascript_admin_args(script: &str) -> Vec<String> {
    vec![
        "-e".to_string(),
        "on run argv".to_string(),
        "-e".to_string(),
        "do shell script (item 1 of argv) with administrator privileges".to_string(),
        "-e".to_string(),
        "end run".to_string(),
        "--".to_string(),
        script.to_string(),
    ]
}

/// Create `dirs` and give `owned_root` back to the current user, prompting
/// for an administrator password.
pub(crate) fn mkdir_chown_with_admin_prompt(
    dirs: &[PathBuf],
    owned_root: &Path,
) -> Result<std::process::Output, String> {
    let user = current_user()?;
    let script = build_mkdir_chown_script(dirs, &user, owned_root);
    std::process::Command::new("osascript")
        .args(osascript_admin_args(&script))
        .output()
        .map_err(|e| format!("Failed to run osascript: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sh_quote_wraps_plain_values() {
        assert_eq!(sh_quote("/Users/a b/.local"), "'/Users/a b/.local'");
    }

    #[test]
    fn sh_quote_escapes_single_quotes() {
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn script_quotes_every_dynamic_value() {
        let script = build_mkdir_chown_script(
            &[
                PathBuf::from("/Users/test/.local/bin"),
                PathBuf::from("/Users/my user/.claude"),
            ],
            "testuser",
            Path::new("/Users/test/.local"),
        );
        assert_eq!(
            script,
            "mkdir -p -- '/Users/test/.local/bin' '/Users/my user/.claude' \
             && chown -R -- 'testuser' '/Users/test/.local'"
        );
    }

    /// A path crafted to break out of quoting must stay one literal word when
    /// a real shell parses the generated command.
    #[cfg(unix)]
    #[test]
    fn hostile_path_cannot_break_out_of_the_script() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let marker = tmp.path().join("pwned");
        let hostile = format!("/tmp/x'; touch {}; echo '", marker.display());
        let script = build_mkdir_chown_script(
            &[PathBuf::from(&hostile)],
            "user",
            Path::new("/tmp/y\"; touch /nope; \""),
        );
        // Swap the privileged commands for `printf` so the test only checks
        // how the shell splits the arguments.
        let harmless = script
            .replace("mkdir -p --", "printf '%s\\n'")
            .replace("chown -R --", "printf '%s\\n'");
        let output = std::process::Command::new("sh")
            .args(["-c", &harmless])
            .output()
            .map_err(|e| e.to_string())?;

        assert!(output.status.success());
        assert!(!marker.exists(), "injected command was executed");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains(&hostile));
        Ok(())
    }

    #[test]
    fn osascript_receives_the_script_as_an_argument() {
        let args = osascript_admin_args("mkdir -p -- '/a\"b'");
        assert_eq!(args.last().map(String::as_str), Some("mkdir -p -- '/a\"b'"));
        // No AppleScript source line contains the script text.
        let sources: Vec<&String> = args
            .iter()
            .zip(args.iter().skip(1))
            .filter(|(flag, _)| flag.as_str() == "-e")
            .map(|(_, source)| source)
            .collect();
        assert_eq!(sources.len(), 3);
        assert!(sources.iter().all(|source| !source.contains("mkdir")));
    }
}

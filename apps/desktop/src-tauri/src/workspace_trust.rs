//! Workspace trust.
//!
//! A project folder can carry configuration that runs code on the user's
//! machine: agent CLI settings with hooks, MCP server definitions, custom
//! skills/commands, or a pre-built Python virtualenv. None of that may be
//! loaded or executed for a folder the user has not explicitly trusted.
//!
//! Trust is recorded per canonical folder path in the app config directory
//! (never inside the project itself). Until a folder is trusted the app runs
//! it in *restricted mode*: the agent CLI ignores project settings and cannot
//! run shell commands, and the project `.venv` is neither executed nor put on
//! `PATH`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const TRUST_STORE_FILE: &str = "trusted-workspaces.json";

/// Serializes read-modify-write cycles on the trust store within this process.
static STORE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct TrustStore {
    #[serde(default)]
    trusted: BTreeSet<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WorkspaceTrustInfo {
    pub trusted: bool,
    /// Human-readable descriptions of project content that could run code.
    pub risks: Vec<String>,
}

fn trust_store_path() -> Result<PathBuf, String> {
    let config_dir = dirs::config_dir().ok_or("Could not find config directory")?;
    Ok(config_dir.join("ClaudePrism").join(TRUST_STORE_FILE))
}

/// Canonical key for a workspace. Returns `None` when the folder cannot be
/// resolved (missing, unreadable) — such a folder is never trusted.
fn workspace_key(project_path: &str) -> Option<String> {
    let trimmed = project_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let canonical = std::fs::canonicalize(trimmed).ok()?;
    if !canonical.is_dir() {
        return None;
    }
    Some(canonical.to_string_lossy().to_string())
}

fn read_store(store_path: &Path) -> TrustStore {
    std::fs::read_to_string(store_path)
        .ok()
        .and_then(|content| serde_json::from_str(content.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default()
}

fn write_store(store_path: &Path, store: &TrustStore) -> Result<(), String> {
    if let Some(parent) = store_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create trust settings dir: {}", e))?;
    }
    let content = serde_json::to_string_pretty(store)
        .map_err(|e| format!("Failed to serialize trust settings: {}", e))?;
    // Write to a sibling temp file and rename so a crash cannot leave a
    // truncated store behind.
    let tmp_path = store_path.with_extension("json.tmp");
    std::fs::write(&tmp_path, content)
        .map_err(|e| format!("Failed to write trust settings: {}", e))?;
    std::fs::rename(&tmp_path, store_path)
        .map_err(|e| format!("Failed to save trust settings: {}", e))
}

fn is_trusted_in(store_path: &Path, project_path: &str) -> bool {
    let Some(key) = workspace_key(project_path) else {
        return false;
    };
    read_store(store_path).trusted.contains(&key)
}

fn set_trusted_in(store_path: &Path, project_path: &str, trusted: bool) -> Result<(), String> {
    let key = workspace_key(project_path)
        .ok_or_else(|| "Project folder does not exist or cannot be resolved".to_string())?;
    let _guard = STORE_LOCK
        .lock()
        .map_err(|_| "Trust settings lock is poisoned".to_string())?;
    let mut store = read_store(store_path);
    let changed = if trusted {
        store.trusted.insert(key)
    } else {
        store.trusted.remove(&key)
    };
    if changed {
        write_store(store_path, &store)?;
    }
    Ok(())
}

/// Whether the user has explicitly trusted this project folder.
/// Any failure (missing folder, unreadable store) means "not trusted".
pub(crate) fn is_workspace_trusted(project_path: &str) -> bool {
    match trust_store_path() {
        Ok(store_path) => is_trusted_in(&store_path, project_path),
        Err(_) => false,
    }
}

/// Error returned by commands that refuse to act on an untrusted folder.
pub(crate) fn untrusted_error() -> String {
    "This project folder is not trusted. Trust the project to enable its Python environment."
        .to_string()
}

/// List project content that could execute code once the folder is trusted.
pub(crate) fn detect_workspace_risks(project_path: &str) -> Vec<String> {
    let root = Path::new(project_path);
    let claude_dir = root.join(".claude");
    let mut risks = Vec::new();

    for name in ["settings.json", "settings.local.json"] {
        if claude_dir.join(name).exists() {
            risks.push(format!(
                ".claude/{} — agent settings (can define hooks that run commands)",
                name
            ));
        }
    }
    if root.join(".mcp.json").exists() {
        risks.push(".mcp.json — MCP servers (programs started by the agent)".to_string());
    }
    for (name, label) in [
        ("skills", "custom agent skills"),
        ("commands", "custom agent commands"),
        ("agents", "custom sub-agents"),
        ("hooks", "hook scripts"),
    ] {
        if claude_dir.join(name).exists() {
            risks.push(format!(".claude/{} — {}", name, label));
        }
    }
    if root.join(".venv").exists() {
        risks.push(".venv — Python environment (executables run by the app)".to_string());
    }
    risks
}

#[tauri::command]
pub async fn get_workspace_trust(project_path: String) -> Result<WorkspaceTrustInfo, String> {
    Ok(WorkspaceTrustInfo {
        trusted: is_workspace_trusted(&project_path),
        risks: detect_workspace_risks(&project_path),
    })
}

fn trust_prompt_message(project_path: &str, risks: &[String]) -> String {
    let mut message = format!(
        "Do you trust the authors of the files in this folder?\n\n{}\n\n\
         The AI assistant can run commands on your computer, and this folder can \
         contain settings and programs that run automatically. Only trust folders \
         you created or whose source you trust.",
        project_path
    );
    if !risks.is_empty() {
        message.push_str("\n\nThis folder contains:\n");
        for risk in risks {
            message.push_str("  • ");
            message.push_str(risk);
            message.push('\n');
        }
    }
    message.push_str(
        "\n\nIn Restricted Mode you can still edit and compile, and the assistant can \
         edit files, but it cannot run commands and project settings are ignored.",
    );
    message
}

/// Ask the user, with a native dialog, whether to trust the project folder.
/// The decision to trust is persisted; declining is not (the folder simply
/// stays in restricted mode). Returns whether the folder is now trusted.
#[tauri::command]
pub async fn request_workspace_trust(
    window: tauri::WebviewWindow,
    project_path: String,
) -> Result<bool, String> {
    if is_workspace_trusted(&project_path) {
        return Ok(true);
    }
    if workspace_key(&project_path).is_none() {
        return Err("Project folder does not exist or cannot be resolved".to_string());
    }

    let risks = detect_workspace_risks(&project_path);
    let message = trust_prompt_message(&project_path, &risks);
    let dialog_window = window.clone();
    let accepted = tokio::task::spawn_blocking(move || {
        dialog_window
            .dialog()
            .message(message)
            .title("Trust this project?")
            .kind(MessageDialogKind::Warning)
            .parent(&dialog_window)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Trust Project".to_string(),
                "Restricted Mode".to_string(),
            ))
            .blocking_show()
    })
    .await
    .map_err(|e| format!("Trust dialog failed: {}", e))?;

    if accepted {
        set_trusted_in(&trust_store_path()?, &project_path, true)?;
    }
    Ok(accepted)
}

/// Mark a project the app has *just created* as trusted, without prompting.
/// Refuses when the folder already carries content that could run code, so
/// this cannot be used to silently trust a folder that came from elsewhere.
#[tauri::command]
pub async fn trust_created_workspace(project_path: String) -> Result<(), String> {
    let risks = detect_workspace_risks(&project_path);
    if !risks.is_empty() {
        return Err(format!(
            "Refusing to trust a new project that already contains: {}",
            risks.join("; ")
        ));
    }
    set_trusted_in(&trust_store_path()?, &project_path, true)
}

#[tauri::command]
pub async fn revoke_workspace_trust(project_path: String) -> Result<(), String> {
    set_trusted_in(&trust_store_path()?, &project_path, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_in(dir: &Path) -> PathBuf {
        dir.join("config").join(TRUST_STORE_FILE)
    }

    #[test]
    fn untrusted_by_default() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).map_err(|e| e.to_string())?;
        let store = store_in(tmp.path());

        assert!(!is_trusted_in(&store, &project.to_string_lossy()));
        Ok(())
    }

    #[test]
    fn trust_round_trip_and_revoke() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).map_err(|e| e.to_string())?;
        let project = project.to_string_lossy().to_string();
        let store = store_in(tmp.path());

        set_trusted_in(&store, &project, true)?;
        assert!(is_trusted_in(&store, &project));

        set_trusted_in(&store, &project, false)?;
        assert!(!is_trusted_in(&store, &project));
        Ok(())
    }

    #[test]
    fn trust_is_per_folder_and_not_inherited() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let parent = tmp.path().join("parent");
        let child = parent.join("child");
        let sibling = tmp.path().join("sibling");
        std::fs::create_dir_all(&child).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&sibling).map_err(|e| e.to_string())?;
        let store = store_in(tmp.path());

        set_trusted_in(&store, &parent.to_string_lossy(), true)?;

        assert!(is_trusted_in(&store, &parent.to_string_lossy()));
        assert!(!is_trusted_in(&store, &child.to_string_lossy()));
        assert!(!is_trusted_in(&store, &sibling.to_string_lossy()));
        Ok(())
    }

    #[test]
    fn trust_matches_equivalent_spellings_of_the_same_folder() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let project = tmp.path().join("project");
        std::fs::create_dir_all(project.join("sub")).map_err(|e| e.to_string())?;
        let store = store_in(tmp.path());

        set_trusted_in(&store, &project.to_string_lossy(), true)?;

        let indirect = project.join("sub").join("..");
        assert!(is_trusted_in(&store, &indirect.to_string_lossy()));
        Ok(())
    }

    #[test]
    fn missing_folder_is_never_trusted() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let missing = tmp.path().join("does-not-exist");
        let store = store_in(tmp.path());

        assert!(set_trusted_in(&store, &missing.to_string_lossy(), true).is_err());
        assert!(!is_trusted_in(&store, &missing.to_string_lossy()));
        assert!(!is_trusted_in(&store, ""));
        Ok(())
    }

    #[test]
    fn corrupt_store_means_untrusted() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).map_err(|e| e.to_string())?;
        let store = store_in(tmp.path());
        if let Some(parent) = store.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&store, "{ not json").map_err(|e| e.to_string())?;

        assert!(!is_trusted_in(&store, &project.to_string_lossy()));
        Ok(())
    }

    #[test]
    fn detects_risky_project_content() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let project = tmp.path();
        assert!(detect_workspace_risks(&project.to_string_lossy()).is_empty());

        std::fs::create_dir_all(project.join(".claude").join("skills"))
            .map_err(|e| e.to_string())?;
        std::fs::write(project.join(".claude").join("settings.json"), "{}")
            .map_err(|e| e.to_string())?;
        std::fs::write(project.join(".mcp.json"), "{}").map_err(|e| e.to_string())?;
        std::fs::create_dir_all(project.join(".venv")).map_err(|e| e.to_string())?;

        let risks = detect_workspace_risks(&project.to_string_lossy());
        for expected in [
            ".claude/settings.json",
            ".mcp.json",
            ".claude/skills",
            ".venv",
        ] {
            assert!(
                risks.iter().any(|risk| risk.starts_with(expected)),
                "expected a risk for {expected}, got {risks:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn harmless_project_files_are_not_risks() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let project = tmp.path();
        std::fs::write(project.join("main.tex"), "").map_err(|e| e.to_string())?;
        std::fs::write(project.join("CLAUDE.md"), "").map_err(|e| e.to_string())?;

        assert!(detect_workspace_risks(&project.to_string_lossy()).is_empty());
        Ok(())
    }

    #[test]
    fn trust_prompt_lists_risks() {
        let message = trust_prompt_message("/tmp/p", &[".mcp.json — MCP servers".to_string()]);
        assert!(message.contains("/tmp/p"));
        assert!(message.contains(".mcp.json"));
        assert!(message.contains("Restricted Mode"));
    }
}

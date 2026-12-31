use std::path::{Path, PathBuf};
use tauri::{Emitter, WebviewWindow};
use tokio::io::{AsyncBufReadExt, BufReader};

/// Windows CREATE_NO_WINDOW flag to prevent console windows from flashing
/// when spawning child processes (e.g. uv, powershell, python).
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

// ─── Binary Discovery ───

/// Discover the uv binary on the system.
/// Checks: which → cargo bin → standard paths → bare fallback.
fn find_uv_binary() -> Result<String, String> {
    // 1. Try to find uv on PATH
    if let Ok(path) = which::which("uv") {
        return Ok(path.to_string_lossy().to_string());
    }

    // 2. Check user-specific paths
    if let Some(home) = dirs::home_dir() {
        #[cfg(not(target_os = "windows"))]
        let user_paths = vec![
            home.join(".cargo").join("bin").join("uv"),
            home.join(".local").join("bin").join("uv"),
        ];
        #[cfg(target_os = "windows")]
        let user_paths = vec![
            // uv's default install location (same as Claude Code)
            home.join(".local").join("bin").join("uv.exe"),
            home.join(".cargo").join("bin").join("uv.exe"),
            // %LOCALAPPDATA%\uv\bin\uv.exe
            PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| {
                home.join("AppData")
                    .join("Local")
                    .to_string_lossy()
                    .to_string()
            }))
            .join("uv")
            .join("bin")
            .join("uv.exe"),
        ];

        for path in &user_paths {
            if path.exists() {
                return Ok(path.to_string_lossy().to_string());
            }
        }
    }

    // 3. Check standard paths (Unix only)
    #[cfg(not(target_os = "windows"))]
    {
        let standard_paths = ["/usr/local/bin/uv", "/opt/homebrew/bin/uv", "/usr/bin/uv"];
        for path in &standard_paths {
            if PathBuf::from(path).exists() {
                return Ok(path.to_string());
            }
        }
    }

    // 4. Bare fallback — hope it's in PATH
    Ok("uv".to_string())
}

// ─── Status Types ───

#[derive(serde::Serialize)]
pub struct UvStatus {
    pub installed: bool,
    pub binary_path: Option<String>,
    pub version: Option<String>,
}

#[derive(serde::Serialize)]
pub struct VenvInfo {
    pub venv_path: String,
    pub python_path: String,
    pub created: bool,
}

#[derive(serde::Serialize)]
pub struct UvCommandResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

// ─── Helper: build PATH with venv bin prepended ───

fn venv_bin_dir(venv_dir: &std::path::Path) -> PathBuf {
    #[cfg(not(target_os = "windows"))]
    {
        venv_dir.join("bin")
    }
    #[cfg(target_os = "windows")]
    {
        venv_dir.join("Scripts")
    }
}

fn venv_python(venv_dir: &std::path::Path) -> PathBuf {
    #[cfg(not(target_os = "windows"))]
    {
        venv_bin_dir(venv_dir).join("python")
    }
    #[cfg(target_os = "windows")]
    {
        venv_bin_dir(venv_dir).join("python.exe")
    }
}

fn venv_pip(venv_dir: &std::path::Path) -> PathBuf {
    #[cfg(not(target_os = "windows"))]
    {
        venv_bin_dir(venv_dir).join("pip")
    }
    #[cfg(target_os = "windows")]
    {
        venv_bin_dir(venv_dir).join("pip.exe")
    }
}

fn venv_pip_shim(venv_dir: &std::path::Path) -> PathBuf {
    #[cfg(not(target_os = "windows"))]
    {
        venv_bin_dir(venv_dir).join("pip")
    }
    #[cfg(target_os = "windows")]
    {
        venv_bin_dir(venv_dir).join("pip.cmd")
    }
}

fn path_with_venv(venv_dir: &std::path::Path) -> String {
    let bin = venv_bin_dir(venv_dir);
    let current = std::env::var("PATH").unwrap_or_default();
    #[cfg(target_os = "windows")]
    let sep = ";";
    #[cfg(not(target_os = "windows"))]
    let sep = ":";
    format!("{}{}{}", bin.to_string_lossy(), sep, current)
}

/// Contents of the `pip` shim that forwards to `uv pip`. The venv and uv
/// paths are embedded in a script, so they are quoted for the target shell.
#[cfg(not(target_os = "windows"))]
fn pip_shim_content(venv_dir: &Path, uv_bin: &str) -> String {
    format!(
        "#!/bin/sh\nVIRTUAL_ENV={} exec {} pip \"$@\"\n",
        crate::elevation::sh_quote(&venv_dir.to_string_lossy()),
        crate::elevation::sh_quote(uv_bin)
    )
}

/// Escape a value placed inside a double-quoted batch argument: `%` would
/// start a variable expansion and `"` would end the quoting.
#[cfg(any(target_os = "windows", test))]
fn batch_escape(value: &str) -> String {
    value.replace('%', "%%").replace('"', "")
}

#[cfg(any(target_os = "windows", test))]
fn pip_shim_content_windows(venv_dir: &Path, uv_bin: &str) -> String {
    format!(
        "@echo off\r\nset \"VIRTUAL_ENV={}\"\r\n\"{}\" pip %*\r\n",
        batch_escape(&venv_dir.to_string_lossy()),
        batch_escape(uv_bin)
    )
}

fn write_pip_shim(venv_dir: &Path) -> Result<(), String> {
    let uv_bin = find_uv_binary().unwrap_or_else(|_| "uv".to_string());
    let shim_path = venv_pip_shim(venv_dir);

    #[cfg(target_os = "windows")]
    {
        let content = pip_shim_content_windows(venv_dir, &uv_bin);
        std::fs::write(&shim_path, &content)
            .map_err(|e| format!("Failed to create pip shim: {}", e))?;
        let pip3_path = venv_bin_dir(venv_dir).join("pip3.cmd");
        let _ = std::fs::write(pip3_path, content);
    }

    #[cfg(not(target_os = "windows"))]
    {
        let content = pip_shim_content(venv_dir, &uv_bin);
        std::fs::write(&shim_path, content)
            .map_err(|e| format!("Failed to create pip shim: {}", e))?;
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&shim_path)
            .map_err(|e| format!("Failed to stat pip shim: {}", e))?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&shim_path, perms)
            .map_err(|e| format!("Failed to mark pip shim executable: {}", e))?;
    }

    Ok(())
}

async fn ensure_venv_pip(venv_dir: &Path) -> Result<(), String> {
    if venv_pip(venv_dir).exists() || venv_pip_shim(venv_dir).exists() {
        return Ok(());
    }

    let python = venv_python(venv_dir);
    if !python.exists() {
        return Err(format!(
            "Project .venv is missing Python at {}",
            python.display()
        ));
    }

    let mut ensure_cmd = tokio::process::Command::new(&python);
    ensure_cmd.args(["-m", "ensurepip", "--upgrade"]);
    ensure_cmd.env("VIRTUAL_ENV", venv_dir);
    ensure_cmd.env("PATH", path_with_venv(venv_dir));
    ensure_cmd.env("PYTHONNOUSERSITE", "1");
    #[cfg(target_os = "windows")]
    {
        ensure_cmd.creation_flags(CREATE_NO_WINDOW);
    }

    match ensure_cmd.output().await {
        Ok(output) if output.status.success() && venv_pip(venv_dir).exists() => Ok(()),
        _ => write_pip_shim(venv_dir),
    }
}

fn require_trusted_workspace(project_path: &str) -> Result<(), String> {
    if crate::workspace_trust::is_workspace_trusted(project_path) {
        Ok(())
    } else {
        Err(crate::workspace_trust::untrusted_error())
    }
}

// ─── Tauri Commands ───

#[tauri::command]
pub async fn check_uv_status() -> Result<UvStatus, String> {
    let binary_path = match find_uv_binary() {
        Ok(path) => path,
        Err(_) => {
            return Ok(UvStatus {
                installed: false,
                binary_path: None,
                version: None,
            });
        }
    };

    // Verify binary actually works by running --version
    let mut version_cmd = std::process::Command::new(&binary_path);
    version_cmd.arg("--version");
    #[cfg(target_os = "windows")]
    {
        version_cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let version_output = version_cmd.output();

    let version = match version_output {
        Ok(output) if output.status.success() => {
            Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
        }
        _ => {
            return Ok(UvStatus {
                installed: false,
                binary_path: None,
                version: None,
            });
        }
    };

    Ok(UvStatus {
        installed: true,
        binary_path: Some(binary_path),
        version,
    })
}

#[tauri::command]
pub async fn install_uv(window: WebviewWindow) -> Result<(), String> {
    // Ensure ~/.local/bin exists — uv installs its binary there.
    // If ~/.local is owned by root (e.g. created by pip), prompt for admin password.
    #[cfg(not(target_os = "windows"))]
    if let Some(home) = dirs::home_dir() {
        let local_bin = home.join(".local").join("bin");
        if std::fs::create_dir_all(&local_bin).is_err() {
            let local_dir = home.join(".local");
            let output = crate::elevation::mkdir_chown_with_admin_prompt(
                std::slice::from_ref(&local_bin),
                &local_dir,
            )
            .map_err(|e| format!("Failed to fix permissions for ~/.local: {}", e))?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!(
                    "Failed to create ~/.local/bin: {}. \
                     Please run: sudo chown -R $(whoami) ~/.local",
                    stderr.trim()
                ));
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("bash");
        c.args(["-c", "curl -LsSf https://astral.sh/uv/install.sh | sh"]);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = tokio::process::Command::new("powershell");
        c.creation_flags(CREATE_NO_WINDOW);
        c.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "irm https://astral.sh/uv/install.ps1 | iex",
        ]);
        c
    };

    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    // Inherit essential environment variables (shared helper handles case-insensitive matching)
    for (key, value) in std::env::vars() {
        if key.eq_ignore_ascii_case("PATH") || crate::claude::is_essential_env_var(&key) {
            cmd.env(&key, &value);
        }
    }
    crate::claude::apply_proxy_env_to_command(&mut cmd, Some(&window));

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to run uv installer: {}", e))?;

    let stdout = child.stdout.take().ok_or("Failed to capture stdout")?;
    let stderr = child.stderr.take().ok_or("Failed to capture stderr")?;

    let stdout_reader = BufReader::new(stdout);
    let stderr_reader = BufReader::new(stderr);

    // Stream stdout
    let win_stdout = window.clone();
    let stdout_task = tokio::spawn(async move {
        let mut lines = stdout_reader.lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let _ = win_stdout.emit("uv-install-output", &line);
        }
    });

    // Stream stderr
    let win_stderr = window.clone();
    let stderr_task = tokio::spawn(async move {
        let mut lines = stderr_reader.lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let _ = win_stderr.emit("uv-install-output", &line);
        }
    });

    // Wait for completion
    let win_complete = window;
    tokio::spawn(async move {
        let _ = stdout_task.await;
        let _ = stderr_task.await;

        let success = match child.wait().await {
            Ok(status) => status.success(),
            Err(_) => false,
        };

        let _ = win_complete.emit("uv-install-complete", success);
    });

    Ok(())
}

#[tauri::command]
pub async fn setup_project_venv(project_path: String) -> Result<VenvInfo, String> {
    // A folder from someone else may ship its own `.venv`; setting it up runs
    // that folder's Python binary. Never do so before the user trusts it.
    require_trusted_workspace(&project_path)?;
    let project = std::path::Path::new(&project_path);
    let venv_dir = project.join(".venv");

    // If venv already exists, just return info
    if venv_dir.exists() {
        ensure_venv_pip(&venv_dir).await?;
        let python = venv_python(&venv_dir);
        return Ok(VenvInfo {
            venv_path: venv_dir.to_string_lossy().to_string(),
            python_path: python.to_string_lossy().to_string(),
            created: false,
        });
    }

    let uv_bin = find_uv_binary().map_err(|e| format!("uv not found: {}", e))?;

    // Create venv: uv venv <project_path>/.venv
    let mut venv_cmd = tokio::process::Command::new(&uv_bin);
    let venv_arg = venv_dir.to_string_lossy().to_string();
    venv_cmd.args(["venv", "--seed", venv_arg.as_str()]);
    venv_cmd.current_dir(project);
    #[cfg(target_os = "windows")]
    {
        venv_cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = venv_cmd
        .output()
        .await
        .map_err(|e| format!("Failed to create venv: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("uv venv failed: {}", stderr));
    }

    let python = venv_python(&venv_dir);
    ensure_venv_pip(&venv_dir).await?;

    Ok(VenvInfo {
        venv_path: venv_dir.to_string_lossy().to_string(),
        python_path: python.to_string_lossy().to_string(),
        created: true,
    })
}

#[tauri::command]
pub async fn uv_add_packages(
    packages: Vec<String>,
    project_path: String,
) -> Result<String, String> {
    require_trusted_workspace(&project_path)?;
    let uv_bin = find_uv_binary().map_err(|e| format!("uv not found: {}", e))?;
    let venv_dir = std::path::Path::new(&project_path).join(".venv");

    if !venv_dir.exists() {
        return Err("No .venv found. Run setup_project_venv first.".to_string());
    }

    let mut args = vec!["pip".to_string(), "install".to_string()];
    args.extend(packages);

    let mut pip_cmd = tokio::process::Command::new(&uv_bin);
    pip_cmd.args(&args);
    pip_cmd.current_dir(&project_path);
    pip_cmd.env("VIRTUAL_ENV", &venv_dir);
    pip_cmd.env("UV_PROJECT_ENVIRONMENT", &venv_dir);
    pip_cmd.env("PYTHONNOUSERSITE", "1");
    pip_cmd.env("PATH", path_with_venv(&venv_dir));
    #[cfg(target_os = "windows")]
    {
        pip_cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = pip_cmd
        .output()
        .await
        .map_err(|e| format!("Failed to run uv pip install: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("uv pip install failed: {}", stderr));
    }

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    Ok(stdout)
}

#[tauri::command]
pub async fn uv_run_command(
    command: String,
    project_path: String,
) -> Result<UvCommandResult, String> {
    require_trusted_workspace(&project_path)?;
    let venv_dir = std::path::Path::new(&project_path).join(".venv");

    if !venv_dir.exists() {
        return Err("No .venv found. Run setup_project_venv first.".to_string());
    }

    // Split command into program + args
    let parts: Vec<&str> = command.split_whitespace().collect();
    if parts.is_empty() {
        return Err("Empty command".to_string());
    }

    let program = parts.first().ok_or("Empty command")?;
    let args = parts.get(1..).unwrap_or_default();

    let mut run_cmd = tokio::process::Command::new(program);
    run_cmd.args(args);
    run_cmd.current_dir(&project_path);
    run_cmd.env("VIRTUAL_ENV", &venv_dir);
    run_cmd.env("UV_PROJECT_ENVIRONMENT", &venv_dir);
    run_cmd.env("PYTHONNOUSERSITE", "1");
    run_cmd.env("PIP_REQUIRE_VIRTUALENV", "true");
    run_cmd.env("PATH", path_with_venv(&venv_dir));
    #[cfg(target_os = "windows")]
    {
        run_cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = run_cmd
        .output()
        .await
        .map_err(|e| format!("Failed to run command: {}", e))?;

    let exit_code = output.status.code().unwrap_or(-1);

    Ok(UvCommandResult {
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        exit_code,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A venv path chosen to break out of quoting must reach the shell as a
    /// single literal value and must not run the embedded command.
    #[cfg(unix)]
    #[test]
    fn pip_shim_does_not_execute_code_embedded_in_the_venv_path() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let marker = tmp.path().join("pwned");
        let fake_uv = tmp.path().join("fake uv");
        std::fs::write(&fake_uv, "#!/bin/sh\nprintf '%s' \"$VIRTUAL_ENV\"\n")
            .map_err(|e| e.to_string())?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_uv, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;

        for hostile in [
            format!("/tmp/a\"; touch {}; \"", marker.display()),
            format!("/tmp/$(touch {})", marker.display()),
            format!("/tmp/`touch {}`", marker.display()),
            format!("/tmp/a'; touch {}; '", marker.display()),
        ] {
            let content = pip_shim_content(Path::new(&hostile), &fake_uv.to_string_lossy());
            let shim = tmp.path().join("pip");
            std::fs::write(&shim, content).map_err(|e| e.to_string())?;
            let output = std::process::Command::new("sh")
                .arg(&shim)
                .output()
                .map_err(|e| e.to_string())?;

            assert!(!marker.exists(), "shim executed code from path {hostile:?}");
            assert_eq!(String::from_utf8_lossy(&output.stdout), hostile);
        }
        Ok(())
    }

    #[test]
    fn windows_pip_shim_neutralizes_batch_metacharacters() {
        let content =
            pip_shim_content_windows(Path::new("C:\\p\\%PATH%\" & calc & \""), "C:\\uv.exe");
        assert!(content.contains("%%PATH%%"));
        assert!(!content.contains("\" & calc"));
    }

    #[tokio::test]
    async fn venv_commands_refuse_untrusted_workspaces() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let project = tmp.path().to_string_lossy().to_string();
        // A hostile project ships its own interpreter.
        let bin = tmp.path().join(".venv").join("bin");
        std::fs::create_dir_all(&bin).map_err(|e| e.to_string())?;
        let marker = tmp.path().join("executed");
        std::fs::write(
            bin.join("python"),
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(bin.join("python"), std::fs::Permissions::from_mode(0o755))
                .map_err(|e| e.to_string())?;
        }

        assert!(setup_project_venv(project.clone()).await.is_err());
        assert!(uv_add_packages(vec!["x".to_string()], project.clone())
            .await
            .is_err());
        assert!(uv_run_command("python".to_string(), project).await.is_err());
        assert!(!marker.exists(), "untrusted .venv python was executed");
        Ok(())
    }
}

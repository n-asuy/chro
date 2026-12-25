//! Opening workspaces and files in other applications: the process launch
//! behind `ExternalTarget::Workspace` and `ExternalTarget::File`. Which
//! applications exist, their labels and stored ids, and how a failure is
//! described stay portable in `open_in.rs`.
//!
//! Paths always travel as single process arguments, never through a shell
//! command string.

use std::path::Path;
use std::process::Command;

#[cfg(target_os = "windows")]
use std::ffi::OsStr;
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt as _;
#[cfg(target_os = "windows")]
use windows::{
    core::HSTRING,
    Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};

#[cfg(target_os = "macos")]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::process::Stdio;

#[cfg(target_os = "macos")]
use serde::de::DeserializeOwned;
#[cfg(target_os = "macos")]
use serde::Deserialize;

use ::shell::open_in::OpenInAppId;

pub fn open_workspace(path: &Path, selected: OpenInAppId) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("The workspace path must be absolute.".into());
    }
    #[cfg(target_os = "macos")]
    {
        if selected == OpenInAppId::Cmux {
            return open_in_cmux(path);
        }
        let mut command = mac_workspace_command(path, selected)?;
        run(&mut command)
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = match selected {
            OpenInAppId::FileManager => {
                return windows_shell_open(path.as_os_str());
            }
            OpenInAppId::Cursor => {
                let mut command = process::std_command("cursor.exe");
                command.arg(path);
                command
            }
            OpenInAppId::Zed => {
                let mut command = process::std_command("zed.exe");
                command.arg(path);
                command
            }
            OpenInAppId::Obsidian => {
                let uri = obsidian_uri(path);
                return windows_shell_open(OsStr::new(&uri));
            }
            OpenInAppId::Powershell => windows_powershell_command(path),
            _ => return Err("That Open in option is not available on Windows.".into()),
        };
        launch_windows(&mut command)
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let mut command = match selected {
            OpenInAppId::FileManager => {
                let mut command = process::std_command("xdg-open");
                command.arg(path);
                command
            }
            OpenInAppId::Cursor => app_command("cursor", path),
            OpenInAppId::Zed => app_command("zed", path),
            OpenInAppId::Obsidian => {
                let mut command = process::std_command("xdg-open");
                command.arg(obsidian_uri(path));
                command
            }
            _ => return Err("That Open in option is not available on Linux.".into()),
        };
        run(&mut command)
    }
}

/// Check both the displayed name and the actual target on the host that
/// launches it. Pass the resolved path to the OS, never the original symlink.
pub(super) fn open_workspace_document(
    path: &Path,
    root: &Path,
    open: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    use ::shell::open_target::is_external_document;

    let denied = "The document must be a regular file in the workspace.";
    if !root.is_absolute() || !path.is_absolute() || !is_external_document(path) {
        return Err(denied.into());
    }
    let root = root.canonicalize().map_err(|_| denied)?;
    let file = path.canonicalize().map_err(|_| denied)?;
    if !root.is_dir() || !file.starts_with(&root) || !file.is_file() || !is_external_document(&file)
    {
        return Err(denied.into());
    }
    open(&file)
}

/// Open one local file with the platform default application. The path is
/// passed as a single process argument (never through a shell command string).
pub fn open_file_with_default_app(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("The file path must be absolute.".into());
    }
    if !path.is_file() {
        return Err("The file is no longer available on disk.".into());
    }
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = process::std_command("/usr/bin/open");
        command.arg(path);
        command
    };
    #[cfg(target_os = "windows")]
    return windows_shell_open(path.as_os_str());
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let mut command = {
        let mut command = process::std_command("xdg-open");
        command.arg(path);
        command
    };
    #[cfg(not(target_os = "windows"))]
    {
        run(&mut command)
    }
}

#[cfg(target_os = "windows")]
fn windows_shell_open(target: &OsStr) -> Result<(), String> {
    let target = HSTRING::from(target);
    let result = unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            &target,
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!(
            "The operating system could not open the target (ShellExecuteW code {}).",
            result.0 as isize
        ))
    }
}

#[cfg(target_os = "windows")]
fn windows_powershell_command(path: &Path) -> Command {
    use base64::Engine as _;

    // -EncodedCommand consumes UTF-16LE and keeps every path character out of
    // cmd.exe parsing. The generated literal has its own regression test.
    let script = powershell_set_location_script(path);
    let bytes = script
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut command = process::std_command("powershell.exe");
    command
        .arg("-NoExit")
        .arg("-EncodedCommand")
        .arg(encoded)
        // The packaged GUI has no console. Make the requested terminal
        // visible and independent from Chro's own process lifetime.
        .creation_flags(0x0000_0010);
    command
}

#[cfg(any(target_os = "windows", test))]
fn powershell_set_location_script(path: &Path) -> String {
    // Doubling single quotes is PowerShell's literal-string escape, so shell
    // metacharacters, spaces and newlines remain path data.
    let escaped = path.to_string_lossy().replace('\'', "''");
    format!("Set-Location -LiteralPath '{escaped}'")
}

#[cfg(target_os = "windows")]
fn launch_windows(command: &mut Command) -> Result<(), String> {
    command
        .spawn()
        .map(|_child| ())
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "macos")]
fn mac_open_app(app: &str, path: &Path) -> Command {
    let mut command = process::std_command("/usr/bin/open");
    command.arg("-a").arg(app).arg(path);
    command
}

#[cfg(target_os = "macos")]
fn mac_workspace_command(path: &Path, selected: OpenInAppId) -> Result<Command, String> {
    match selected {
        OpenInAppId::FileManager => {
            let mut command = process::std_command("/usr/bin/open");
            command.arg(path);
            Ok(command)
        }
        OpenInAppId::Cursor => Ok(mac_open_app("Cursor", path)),
        OpenInAppId::Zed => Ok(mac_open_app("Zed", path)),
        OpenInAppId::Obsidian => {
            let mut command = process::std_command("/usr/bin/open");
            command.arg(obsidian_uri(path));
            Ok(command)
        }
        OpenInAppId::Terminal => Ok(mac_open_app("Terminal", path)),
        OpenInAppId::Iterm2 => Ok(mac_open_app("iTerm", path)),
        OpenInAppId::Cmux => Err("cmux uses its native workspace command.".into()),
        OpenInAppId::Powershell => Err("PowerShell is not an Open in option on macOS.".into()),
    }
}

/// Focus a cmux workspace already rooted at this project, creating one only
/// when no match exists. `cmux open` always creates a workspace, so treating it
/// like the other application launchers would stack duplicates on every click.
#[cfg(target_os = "macos")]
fn open_in_cmux(path: &Path) -> Result<(), String> {
    let Some(binary) = resolve_cmux_binary() else {
        return Err(
            "cmux CLI not found. Install cmux (brew install --cask cmux) and launch it once so it installs the `cmux` command."
                .into(),
        );
    };
    open_in_cmux_with(&binary, path, foreground_cmux)
}

#[cfg(target_os = "macos")]
fn open_in_cmux_with(binary: &Path, path: &Path, foreground: impl Fn()) -> Result<(), String> {
    if let Some(workspace_id) = find_cmux_workspace_for(binary, path) {
        let status = process::std_command(binary)
            .arg("workspace")
            .arg("select")
            .arg(workspace_id)
            .env("CMUX_QUIET", "1")
            .stdin(Stdio::null())
            .status()
            .map_err(|error| error.to_string())?;
        if status.success() {
            foreground();
            return Ok(());
        }
        // The workspace can disappear after listing; recover by creating a
        // fresh workspace instead of surfacing a stale-selection failure.
    }

    let status = process::std_command(binary)
        .arg("open")
        .arg(path)
        .stdin(Stdio::null())
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err(format!(
            "cmux open exited with status {}",
            status
                .code()
                .map(|code| code.to_string())
                .unwrap_or_else(|| "unknown".into())
        ));
    }
    foreground();
    Ok(())
}

#[cfg(target_os = "macos")]
fn foreground_cmux() {
    let _ = process::std_command("/usr/bin/open")
        .arg("-a")
        .arg("cmux")
        .stdin(Stdio::null())
        .status();
}

#[cfg(target_os = "macos")]
#[derive(Deserialize)]
struct CmuxWindow {
    id: String,
}

#[cfg(target_os = "macos")]
#[derive(Deserialize)]
struct CmuxWorkspaceList {
    workspaces: Vec<CmuxWorkspace>,
}

#[cfg(target_os = "macos")]
#[derive(Deserialize)]
struct CmuxWorkspace {
    id: String,
    current_directory: Option<String>,
}

/// Exact directory matches win; otherwise the closest active directory below
/// the project root wins. A sibling or parent is never considered the same
/// workspace, which keeps independent worktrees isolated.
#[cfg(target_os = "macos")]
fn find_cmux_workspace_for(binary: &Path, target: &Path) -> Option<String> {
    let target = canonicalize_lenient(target);
    let windows: Vec<CmuxWindow> =
        cmux_json(binary, &["--id-format", "uuids", "list-windows", "--json"])?;
    let mut best: Option<(usize, String)> = None;
    for window in windows {
        let Some(list) = cmux_json::<CmuxWorkspaceList>(
            binary,
            &[
                "--id-format",
                "uuids",
                "workspace",
                "list",
                "--json",
                "--window",
                &window.id,
            ],
        ) else {
            continue;
        };
        for workspace in list.workspaces {
            let Some(directory) = workspace.current_directory else {
                continue;
            };
            let directory = canonicalize_lenient(Path::new(&directory));
            let Some(score) = directory_match_score(&target, &directory) else {
                continue;
            };
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score < *best_score)
            {
                best = Some((score, workspace.id));
            }
        }
    }
    best.map(|(_, id)| id)
}

#[cfg(target_os = "macos")]
fn directory_match_score(target: &Path, directory: &Path) -> Option<usize> {
    directory
        .strip_prefix(target)
        .ok()
        .map(|rest| rest.components().count())
}

#[cfg(target_os = "macos")]
fn canonicalize_lenient(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(target_os = "macos")]
fn cmux_json<T: DeserializeOwned>(binary: &Path, args: &[&str]) -> Option<T> {
    let output = process::std_command(binary)
        .args(args)
        .env("CMUX_QUIET", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| serde_json::from_slice(&output.stdout).ok())
        .flatten()
}

#[cfg(target_os = "macos")]
fn resolve_cmux_binary() -> Option<PathBuf> {
    if let Ok(value) = std::env::var("CMUX_BIN") {
        let path = PathBuf::from(value.trim());
        if path.is_file() {
            return Some(path);
        }
    }

    const BUNDLE_CLI: &str = "Contents/Resources/bin/cmux";
    let mut candidates = vec![
        PathBuf::from("/Applications/cmux.app").join(BUNDLE_CLI),
        PathBuf::from("/usr/local/bin/cmux"),
        PathBuf::from("/opt/homebrew/bin/cmux"),
    ];
    if let Some(base) = directories::BaseDirs::new() {
        candidates.push(
            base.home_dir()
                .join("Applications/cmux.app")
                .join(BUNDLE_CLI),
        );
    }
    if let Some(candidate) = candidates.into_iter().find(|path| path.is_file()) {
        return Some(candidate);
    }
    resolve_via_login_shell("cmux")
}

#[cfg(target_os = "macos")]
fn resolve_via_login_shell(command: &str) -> Option<PathBuf> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let output = process::std_command(shell)
        .args(["-lc", &format!("command -v {command}")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    path.is_file().then_some(path)
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn app_command(app: &str, path: &Path) -> Command {
    let mut command = process::std_command(app);
    command.arg(path);
    command
}

#[cfg(not(target_os = "windows"))]
fn run(command: &mut Command) -> Result<(), String> {
    let output = command.output().map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(format!(
            "Open in failed with {}.{}",
            output.status,
            if detail.is_empty() {
                String::new()
            } else {
                format!(" {detail}")
            }
        ))
    }
}

fn obsidian_uri(path: &Path) -> String {
    let bytes = path.to_string_lossy();
    let mut encoded = String::with_capacity(bytes.len());
    for byte in bytes.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(*byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("obsidian://open?path={encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn failed_processes_keep_the_exit_marker_even_when_stderr_has_details() {
        let error =
            run(process::std_command("/bin/sh").args(["-c", "printf diagnostic >&2; exit 1"]))
                .unwrap_err();
        assert!(error.contains("failed with"));
        assert!(error.contains("diagnostic"));
        assert!(::shell::open_in::error_description(
            "Editor",
            &error,
            ui_core::i18n::Locale::En,
            ui_core::host::Platform::Mac
        )
        .contains("Open it from Editor directly."));
    }

    #[test]
    fn obsidian_uri_percent_encodes_absolute_paths_losslessly() {
        assert_eq!(
            obsidian_uri(Path::new("/Users/me/My Vault/資料")),
            "obsidian://open?path=%2FUsers%2Fme%2FMy%20Vault%2F%E8%B3%87%E6%96%99"
        );
    }

    #[cfg(unix)]
    #[test]
    fn workspace_document_rejects_a_symlink_to_an_outside_document() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("work");
        std::fs::create_dir(&root).unwrap();
        let link = root.join("escape.pptx");
        let other = dir.path().join("outside.pptx");
        std::fs::write(&other, b"other").unwrap();
        std::os::unix::fs::symlink(other, &link).unwrap();
        assert!(open_workspace_document(&link, &root, |_| panic!("escaped the root")).is_err());
    }

    #[test]
    fn workspace_document_opens_only_regular_files_in_the_allowed_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("work");
        std::fs::create_dir(&root).unwrap();
        let file = root.join("計画.PPTX");
        std::fs::write(&file, b"slides").unwrap();
        let mut opened = None;
        open_workspace_document(&file, &root, |path| {
            opened = Some(path.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(opened, Some(file.canonicalize().unwrap()));
        let folder = root.join("directory.pptx");
        std::fs::create_dir(&folder).unwrap();
        let other = dir.path().join("outside.pptx");
        std::fs::write(&other, b"other").unwrap();
        let reject = |path: &Path| {
            assert!(open_workspace_document(path, &root, |_| panic!(
                "unexpected handoff: {path:?}"
            ))
            .is_err());
        };
        reject(&folder);
        reject(&other);
        reject(&root.join("missing.docx"));
        for ext in [
            "EXE", "APP", "PKG", "msi", "bat", "sh", "command", "js", "ps1", "py",
        ] {
            let program = root.join(format!("tool.{ext}"));
            std::fs::write(&program, b"program").unwrap();
            reject(&program);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let disguised = root.join("disguised.docx");
            symlink(root.join("tool.EXE"), &disguised).unwrap();
            reject(&disguised);
            let socket = root.join("socket.pptx");
            let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            reject(&socket);
        }
    }

    #[test]
    fn default_file_open_rejects_relative_and_missing_paths_before_launch() {
        assert_eq!(
            open_file_with_default_app(Path::new("notes.md")),
            Err("The file path must be absolute.".into())
        );
        let missing =
            std::env::temp_dir().join(format!("chro-open-missing-{}", std::process::id()));
        assert_eq!(
            open_file_with_default_app(&missing),
            Err("The file is no longer available on disk.".into())
        );
    }

    #[test]
    fn powershell_workspace_path_is_always_literal_data() {
        assert_eq!(
            powershell_set_location_script(Path::new("C:/Work/O'Brien & stop\nnext")),
            "Set-Location -LiteralPath 'C:/Work/O''Brien & stop\nnext'"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cmux_directory_matching_accepts_only_the_target_and_descendants() {
        let target = Path::new("/workspace/project");
        assert_eq!(directory_match_score(target, target), Some(0));
        assert_eq!(
            directory_match_score(target, Path::new("/workspace/project/crates/app")),
            Some(2)
        );
        assert_eq!(
            directory_match_score(target, Path::new("/workspace/project-other")),
            None
        );
        assert_eq!(directory_match_score(target, Path::new("/workspace")), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_launchers_preserve_the_workspace_as_one_argument() {
        fn program_and_args(command: Command) -> (String, Vec<String>) {
            (
                command.get_program().to_string_lossy().into_owned(),
                command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect(),
            )
        }

        let path = Path::new("/tmp/Project A/資料");
        assert_eq!(
            program_and_args(mac_workspace_command(path, OpenInAppId::FileManager).unwrap()),
            ("/usr/bin/open".into(), vec![path.display().to_string()])
        );
        assert_eq!(
            program_and_args(mac_workspace_command(path, OpenInAppId::Zed).unwrap()),
            (
                "/usr/bin/open".into(),
                vec!["-a".into(), "Zed".into(), path.display().to_string()]
            )
        );
        assert_eq!(
            program_and_args(mac_workspace_command(path, OpenInAppId::Obsidian).unwrap()),
            (
                "/usr/bin/open".into(),
                vec!["obsidian://open?path=%2Ftmp%2FProject%20A%2F%E8%B3%87%E6%96%99".into()]
            )
        );
    }

    #[cfg(target_os = "macos")]
    fn fake_cmux(select_status: i32) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join("nested")).unwrap();
        let binary = temp.path().join("cmux");
        let log = temp.path().join("commands.log");
        let workspaces = serde_json::json!({
            "workspaces": [
                {"id": "deep", "current_directory": project.join("nested")},
                {"id": "outside", "current_directory": temp.path().join("other")},
                {"id": "exact", "current_directory": project},
            ]
        });
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\ncase \"$*\" in\n  '--id-format uuids list-windows --json') printf '%s' '[{{\"id\":\"window-a\"}}]' ;;\n  '--id-format uuids workspace list --json --window window-a') printf '%s' '{}' ;;\n  'workspace select exact') exit {} ;;\n  open*) exit 0 ;;\n  *) exit 9 ;;\nesac\n",
            log.display(),
            workspaces,
            select_status
        );
        std::fs::write(&binary, script).unwrap();
        let mut permissions = std::fs::metadata(&binary).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&binary, permissions).unwrap();
        (temp, binary, log, project)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cmux_reuses_the_closest_workspace_without_opening_a_duplicate() {
        let (_temp, binary, log, project) = fake_cmux(0);
        let foregrounds = std::cell::Cell::new(0);
        open_in_cmux_with(&binary, &project, || foregrounds.set(foregrounds.get() + 1)).unwrap();
        let commands = std::fs::read_to_string(log).unwrap();
        assert!(commands.contains("--id-format uuids list-windows --json"));
        assert!(commands.contains("workspace list --json --window window-a"));
        assert!(commands.contains("workspace select exact"));
        assert!(!commands.lines().any(|line| line.starts_with("open ")));
        assert_eq!(foregrounds.get(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cmux_recovers_from_a_stale_selection_by_opening_once() {
        let (_temp, binary, log, project) = fake_cmux(7);
        let foregrounds = std::cell::Cell::new(0);
        open_in_cmux_with(&binary, &project, || foregrounds.set(foregrounds.get() + 1)).unwrap();
        let commands = std::fs::read_to_string(log).unwrap();
        assert!(commands.contains("workspace select exact"));
        assert!(commands.lines().any(|line| line.starts_with("open ")));
        assert_eq!(foregrounds.get(), 1);
    }
}

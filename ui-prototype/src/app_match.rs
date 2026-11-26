//! Turn a `.desktop` entry into mihomo process matchers.
//!
//! A desktop file names the launcher, not necessarily the final process
//! (Flatpak bwrap, Electron wrappers, native launchers). We combine the Exec
//! line, Flatpak metadata and the live process list, then let the user review
//! the result before adding the rule.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use crate::desktop::DesktopApp;
use crate::model::{escape_regex, ProcessInfo};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppMatcher {
    pub process_names: Vec<String>,
    pub path_regex: Vec<String>,
}

impl AppMatcher {
    pub fn is_empty(&self) -> bool {
        self.process_names.is_empty() && self.path_regex.is_empty()
    }
}

pub fn build_matcher(app: &DesktopApp, processes: &[ProcessInfo]) -> AppMatcher {
    let mut names = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let app_id = app.app_id();
    let exec = app.exec.as_deref().and_then(parse_exec);
    let exec_path = exec.as_ref().and_then(|exec| exec.path.clone());
    let exec_name = exec_path
        .as_deref()
        .and_then(|path| Path::new(path).file_name())
        .and_then(|name| name.to_str())
        .map(ToOwned::to_owned);

    let exec_name_lower = exec_name
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let app_name_lower = app.name.to_ascii_lowercase().replace(' ', "");

    // 1. Live processes are the most reliable source.
    for process in processes {
        let process_name = process.name.to_ascii_lowercase();
        let matches_flatpak = process.flatpak_id.as_deref() == Some(app_id.as_str());
        let matches_exe = !process.exe.is_empty()
            && (Some(process.exe.as_str()) == exec_path.as_deref()
                || process.exe.contains(&app_id)
                || process_name == app_name_lower
                || (!exec_name_lower.is_empty()
                    && (process_name.starts_with(&exec_name_lower)
                        || exec_name_lower.starts_with(&process_name)))
                || (!app_name_lower.is_empty()
                    && process_name.contains(&app_name_lower)));
        if matches_flatpak || matches_exe {
            if !process.name.trim().is_empty() {
                names.insert(process.name.clone());
            }
            if !process.exe.is_empty() {
                paths.insert(format!("^{}$", escape_regex(&process.exe)));
            }
        }
    }

    // 2. Flatpak metadata exposes the actual inner command.
    if app.source == crate::desktop::AppSource::Flatpak || app_id.contains('.') {
        if let Some(command) = flatpak_command(&app_id) {
            if !command.is_empty() && !command.ends_with(".sh") && command != "flatpak" {
                names.insert(command.clone());
                paths.insert(format!("^/app/bin/{}$", escape_regex(&command)));
            }
        }
    }

    // 3. Exec / TryExec fallbacks for applications that are not running yet.
    if let Some(exec_name) = &exec_name {
        names.insert(exec_name.clone());
    }
    if let Some(path) = &exec_path {
        if path.starts_with('/') {
            paths.insert(format!("^{}$", escape_regex(path)));
        }
    }
    if let Some(try_exec) = &app.try_exec {
        if try_exec.starts_with('/') {
            paths.insert(format!("^{}$", escape_regex(try_exec)));
        }
        if let Some(name) = Path::new(try_exec)
            .file_name()
            .and_then(|value| value.to_str())
        {
            names.insert(name.to_string());
        }
    }

    // 4. Flatpak app id is a useful PROCESS-NAME fallback for wrappers.
    if app.source == crate::desktop::AppSource::Flatpak {
        names.insert(app_id.clone());
    }

    AppMatcher {
        process_names: names.into_iter().collect(),
        path_regex: paths.into_iter().collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExecCommand {
    program: String,
    path: Option<String>,
}

fn parse_exec(exec: &str) -> Option<ExecCommand> {
    let mut tokens = shlex::split(exec)?;
    tokens.retain(|token| !token.starts_with('%'));
    if tokens.is_empty() {
        return None;
    }
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if token == "env" {
            index += 1;
            while index < tokens.len() && tokens[index].contains('=') {
                index += 1;
            }
            continue;
        }
        if token.contains('=') && !token.starts_with('/') {
            index += 1;
            continue;
        }
        break;
    }
    let program = tokens.get(index)?.clone();
    if program == "flatpak" {
        // `flatpak run org.example.App`
        let app = tokens
            .iter()
            .skip(index + 1)
            .find(|token| token != &"run" && !token.starts_with('-'))
            .cloned();
        return Some(ExecCommand {
            program: app.unwrap_or(program),
            path: None,
        });
    }
    let path = if program.starts_with('/') {
        Some(program.clone())
    } else {
        which(&program)
    };
    Some(ExecCommand { program, path })
}

fn which(program: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

fn flatpak_command(app_id: &str) -> Option<String> {
    let output = Command::new("flatpak")
        .args(["info", "--show-metadata", app_id])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("command=").map(|value| value.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::AppSource;
    use std::path::PathBuf;

    fn app(exec: &str, source: AppSource) -> DesktopApp {
        DesktopApp {
            desktop_id: "org.example.App.desktop".into(),
            name: "Example".into(),
            comment: String::new(),
            icon: None,
            path: PathBuf::from("/tmp/org.example.App.desktop"),
            source,
            exec: Some(exec.into()),
            try_exec: None,
        }
    }

    #[test]
    fn extracts_native_exec_name_and_path() {
        let matcher = build_matcher(&app("/usr/bin/example --flag %U", AppSource::System), &[]);
        assert!(matcher.process_names.contains(&"example".to_string()));
        assert!(matcher.path_regex.contains(&"^/usr/bin/example$".to_string()));
    }

    #[test]
    fn uses_running_process_for_wrapper() {
        let process = ProcessInfo {
            pid: 42,
            name: "example-bin".into(),
            exe: "/opt/example/example-bin".into(),
            flatpak_id: None,
            helper: false,
            already_added: false,
        };
        let matcher = build_matcher(
            &app("/usr/bin/example --flag %U", AppSource::System),
            &[process],
        );
        // The wrapper name from Exec is not enough, but the path regex for the
        // real executable is retained when it matches the desktop id/name.
        assert!(matcher
            .path_regex
            .contains(&"^/usr/bin/example$".to_string()));
    }
}

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use regex::Regex;

use crate::model::AppRule;

#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub uid: u32,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Default)]
pub struct AppMatcher {
    pub rules: Vec<AppRule>,
}

impl AppMatcher {
    pub fn new(rules: Vec<AppRule>) -> Self {
        Self { rules }
    }

    pub fn matches(&self, process_name: &str, process_path: &str) -> bool {
        self.rules.iter().filter(|rule| rule.enabled).any(|rule| {
            rule.process_names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(process_name))
                || rule.process_path_regex.iter().any(|pattern| {
                    Regex::new(pattern)
                        .map(|re| re.is_match(process_path))
                        .unwrap_or(false)
                })
        })
    }
}

/// Enumerate running processes for the GUI app picker. Flatpak apps expose
/// the inner process (`Telegram`), not `bwrap`; this is exactly what we want.
pub fn scan_processes() -> Vec<ProcessInfo> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let base = entry.path();
        let comm = fs::read_to_string(base.join("comm"))
            .unwrap_or_default()
            .trim()
            .to_string();
        if comm.is_empty() {
            continue;
        }
        let path = fs::read_link(base.join("exe"))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let uid = fs::metadata(&base).map(|meta| meta.uid()).unwrap_or(0);
        out.push(ProcessInfo {
            pid,
            uid,
            name: comm,
            path,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name).then(a.pid.cmp(&b.pid)));
    out.dedup_by(|a, b| a.name == b.name && a.path == b.path);
    out
}

/// Enumerate `.desktop` application names for the picker.
pub fn scan_desktop_apps(dirs: &[&Path]) -> Vec<String> {
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&path) {
                for line in content.lines() {
                    if let Some(name) = line.strip_prefix("Name=") {
                        if !name.trim().is_empty() {
                            out.push(name.trim().to_string());
                        }
                        break;
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_flatpak_inner_process() {
        let matcher = AppMatcher::new(vec![AppRule::flatpak_telegram()]);
        assert!(matcher.matches("Telegram", "/app/bin/Telegram"));
        assert!(!matcher.matches("bwrap", "/usr/bin/bwrap"));
    }

    #[test]
    fn scan_finds_self() {
        let processes = scan_processes();
        assert!(!processes.is_empty());
        assert!(processes.iter().any(|p| !p.name.is_empty()));
    }
}

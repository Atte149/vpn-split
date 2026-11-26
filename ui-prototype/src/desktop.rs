//! Installed `.desktop` application catalog.
//!
//! Adapted from the numpad++ app chooser (same author, GPL-3.0-or-later):
//! localized names/comments, source badges, icons and deduplication across
//! user, system and Flatpak application directories.

use freedesktop_desktop_entry::{DesktopEntry, Iter as DesktopIter};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppSource {
    System,
    User,
    Flatpak,
}

impl AppSource {
    pub fn label(&self) -> &'static str {
        match self {
            AppSource::System => "Система",
            AppSource::User => "Пользователь",
            AppSource::Flatpak => "Flatpak",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopApp {
    pub desktop_id: String,
    pub name: String,
    pub comment: String,
    pub icon: Option<String>,
    pub path: PathBuf,
    pub source: AppSource,
    pub exec: Option<String>,
    pub try_exec: Option<String>,
}

impl DesktopApp {
    /// Stable rule id: `org.telegram.desktop.desktop` -> `org.telegram.desktop`.
    pub fn app_id(&self) -> String {
        self.desktop_id
            .strip_suffix(".desktop")
            .unwrap_or(&self.desktop_id)
            .to_string()
    }
}

pub fn application_search_dirs() -> Vec<(PathBuf, AppSource)> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push((home.join(".local/share/applications"), AppSource::User));
        dirs.push((
            home.join(".local/share/flatpak/exports/share/applications"),
            AppSource::Flatpak,
        ));
    }
    dirs.push((
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
        AppSource::Flatpak,
    ));
    dirs.push((
        PathBuf::from("/usr/local/share/applications"),
        AppSource::System,
    ));
    dirs.push((PathBuf::from("/usr/share/applications"), AppSource::System));
    dirs
}

fn classify_source(path: &Path) -> AppSource {
    let s = path.to_string_lossy();
    if s.contains("flatpak") {
        AppSource::Flatpak
    } else if s.contains("/.local/share/") {
        AppSource::User
    } else {
        AppSource::System
    }
}

/// Sorted installed GUI applications (System + User + Flatpak).
pub fn list_installed_apps() -> Vec<DesktopApp> {
    let search_dirs: Vec<PathBuf> = application_search_dirs()
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| path.is_dir())
        .collect();
    list_installed_apps_in_dirs(search_dirs)
}

pub fn list_installed_apps_in_dirs(search_dirs: Vec<PathBuf>) -> Vec<DesktopApp> {
    let locales = ["ru", "ru_RU", "en"];
    let mut by_id: HashMap<String, DesktopApp> = HashMap::new();

    for path in DesktopIter::new(search_dirs.into_iter()) {
        let Ok(entry) = DesktopEntry::from_path(path.clone(), Some(&locales)) else {
            continue;
        };
        if entry.no_display() || entry.hidden() {
            continue;
        }
        if entry.type_() != Some("Application") {
            continue;
        }
        if entry.exec().is_none() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        let desktop_id = file_name.to_string();
        // Earlier directories win: User > Flatpak > System.
        if by_id.contains_key(&desktop_id) {
            continue;
        }
        let name = entry
            .name(&locales)
            .map(|value| value.into_owned())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| desktop_id.trim_end_matches(".desktop").to_string());
        let comment = entry
            .comment(&locales)
            .map(|value| value.into_owned())
            .unwrap_or_default();
        let icon = entry.icon().map(|value| value.to_string());
        let source = classify_source(&path);

        by_id.insert(
            desktop_id.clone(),
            DesktopApp {
                desktop_id,
                name,
                comment,
                icon,
                path,
                source,
                exec: entry.exec().map(|value| value.to_string()),
                try_exec: entry.try_exec().map(|value| value.to_string()),
            },
        );
    }

    let mut apps: Vec<DesktopApp> = by_id.into_values().collect();
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

pub fn find_by_id<'a>(apps: &'a [DesktopApp], id: &str) -> Option<&'a DesktopApp> {
    apps.iter().find(|app| {
        app.desktop_id == id || app.app_id() == id || app.name.eq_ignore_ascii_case(id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn parses_localized_desktop_entries_and_filters_hidden() {
        let dir = tempdir().unwrap();
        let app_ok = dir.path().join("org.example.Term.desktop");
        fs::write(
            &app_ok,
            "[Desktop Entry]\nType=Application\nName=Terminal\nName[ru]=Терминал\nComment=Command line\nComment[ru]=Командная строка\nExec=ghostty %U\nIcon=utilities-terminal\n",
        )
        .unwrap();
        let app_hidden = dir.path().join("org.example.Hidden.desktop");
        fs::write(
            &app_hidden,
            "[Desktop Entry]\nType=Application\nName=Hidden\nExec=true\nNoDisplay=true\n",
        )
        .unwrap();

        let apps = list_installed_apps_in_dirs(vec![dir.path().to_path_buf()]);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].desktop_id, "org.example.Term.desktop");
        assert_eq!(apps[0].app_id(), "org.example.Term");
        assert_eq!(apps[0].name, "Терминал");
        assert_eq!(apps[0].comment, "Командная строка");
        assert_eq!(apps[0].exec.as_deref(), Some("ghostty %U"));
    }
}

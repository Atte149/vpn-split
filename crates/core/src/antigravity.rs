//! Native Linux Antigravity Unlocker logic adapted for vpn-split.
//!
//! Principles adapted from `confeden/Antigravity` without closed `relay.rs`
//! or external loopback proxy daemons:
//! 1. Same-length in-place binary patch (`ineligible` -> `inexigible`) with
//!    atomic temp-file + permission preservation and clean revert.
//! 2. Restore `AG_LS_PROXY` -> `https_proxy` (if previously patched by legacy
//!    ag_unlocker) and clean up legacy `AG_LS_PROXY` environment drop-ins so
//!    traffic flows natively through `vpnsplit0` (`mihomo` TUN).
//! 3. Optional Electron/IDE JS auth patch with pristine `.ag_backup`.
//! 4. Gate telemetry parsed directly from local language-server logs
//!    (`ResponseID:` vs `User location is not supported`).

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

pub const ANTIGRAVITY_APP_ID: &str = "agy";
pub const ANTIGRAVITY_APP_NAME: &str = "Antigravity CLI";
pub const ANTIGRAVITY_GUI_APP_ID: &str = "antigravity-gui";
pub const ANTIGRAVITY_GUI_APP_NAME: &str = "Antigravity GUI";
pub const ANTIGRAVITY_H2_KEEPALIVE_APP_ID: &str = "antigravity-h2-keepalive";
pub const ANTIGRAVITY_H2_KEEPALIVE_APP_NAME: &str = "Antigravity H2 keepalive";
pub const ANTIGRAVITY_GATE_DOMAINS: &[&str] = &[
    "daily-cloudcode-pa.googleapis.com",
    "cloudcode-pa.googleapis.com",
    "generativelanguage.googleapis.com",
];

const INELIGIBLE_FROM: &[u8; 10] = b"ineligible";
const INELIGIBLE_TO: &[u8; 10] = b"inexigible";
const PROXY_VAR_LEGACY: &[u8; 11] = b"AG_LS_PROXY";
const PROXY_VAR_ORIG: &[u8; 11] = b"https_proxy";
const JS_BACKUP_EXT: &str = ".ag_backup";
const TEMP_SUFFIX: &str = ".vpnsplit.tmp";
const LOG_TAIL_BYTES: u64 = 256 * 1024;
const LEGACY_HOSTS_BEGIN: &str = "# BEGIN ANTIGRAVITY-BYPASS-RUSSIA";
const LEGACY_HOSTS_END: &str = "# END ANTIGRAVITY-BYPASS-RUSSIA";
pub const SYSTEM_HOSTS_PATH: &str = "/etc/hosts";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    CliBinary,
    IdeJs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchState {
    Patched,
    Unpatched,
    PatchedWithLegacyProxyVar,
    SignatureMissing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetStatus {
    pub path: String,
    pub kind: TargetKind,
    pub size_bytes: u64,
    pub state: PatchState,
    pub ineligible_count: usize,
    pub inexigible_count: usize,
    pub legacy_proxy_var_count: usize,
    pub has_backup: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateVerdict {
    Working,
    RegionRefused,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateEventKind {
    ResponseOk,
    RegionRefused,
    GateCall,
    OAuth,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateLogEvent {
    pub file: String,
    pub stamp: String,
    pub kind: GateEventKind,
    pub line: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateTelemetry {
    pub verdict: GateVerdict,
    pub account: Option<String>,
    pub last_ok_stamp: Option<String>,
    pub last_refusal_stamp: Option<String>,
    pub ok_count: usize,
    pub refusal_count: usize,
    pub recent_events: Vec<GateLogEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntigravityStatus {
    pub targets: Vec<TargetStatus>,
    pub legacy_env_present: bool,
    pub legacy_services_active: Vec<String>,
    pub legacy_hosts_present: bool,
    pub autopatch_enabled: bool,
    pub gate: GateTelemetry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostsCleanup {
    pub path: String,
    pub changed: bool,
    pub removed_lines: usize,
    pub backup: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchOutcome {
    pub target: String,
    pub changed: bool,
    pub replacements: usize,
    pub restored_proxy_var: usize,
    pub message: String,
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn default_agy_path_regex() -> String {
    format!(
        "^{}/\\.local/bin/agy$",
        regex::escape(&home_dir().display().to_string())
    )
}

/// Process paths of the desktop app and the language server it spawns. The
/// language server is the process that talks to the Google gate, so both are
/// listed for the daemon app include-list.
pub fn default_gui_path_regexes() -> Vec<String> {
    let home = regex::escape(&home_dir().display().to_string());
    vec![
        format!("^{home}/\\.local/share/antigravity/antigravity-app$"),
        format!("^{home}/\\.local/share/antigravity/resources/bin/language_server$"),
    ]
}

pub fn gui_install_present() -> bool {
    home_dir()
        .join(".local/share/antigravity/antigravity-app")
        .is_file()
}

/// The keepalive proxy runs from a dedicated hardlink of the Node binary so
/// vpn-split can match its upstream sockets by an exact process path without
/// routing every unrelated `node` process through the tunnel.
pub fn keepalive_binary() -> PathBuf {
    home_dir().join(".local/share/antigravity-h2-keepalive/agy-h2-keepalive")
}

pub fn default_keepalive_path_regex() -> String {
    format!(
        "^{}$",
        regex::escape(&keepalive_binary().display().to_string())
    )
}

pub fn keepalive_install_present() -> bool {
    keepalive_binary().is_file()
}

fn push_discovered(
    found: &mut Vec<(PathBuf, TargetKind)>,
    path: PathBuf,
    kind: TargetKind,
) {
    if !path.is_file() {
        return;
    }
    if let Ok(canon) = fs::canonicalize(&path) {
        if !found.iter().any(|(existing, _)| existing == &canon) {
            found.push((canon, kind));
        }
    }
}

pub fn legacy_env_file() -> PathBuf {
    home_dir().join(".config/environment.d/ag-unlocker.conf")
}

pub fn discover_targets() -> Vec<(PathBuf, TargetKind)> {
    let home = home_dir();
    let mut found = Vec::new();
    let cli_candidates = [
        home.join(".local/bin/agy"),
        home.join(".antigravity/agy"),
        PathBuf::from("/usr/local/bin/agy"),
    ];
    for p in cli_candidates {
        push_discovered(&mut found, p, TargetKind::CliBinary);
    }

    let ide_roots = [
        home.join(".local/share/antigravity"),
        home.join(".local/share/Antigravity"),
        PathBuf::from("/opt/Antigravity"),
        PathBuf::from("/usr/lib/antigravity"),
    ];
    for root in ide_roots {
        for rel in [
            "resources/app/out/main.js",
            "resources/app/dist/main.js",
            "resources/app/extensions/antigravity/dist/extension.js",
        ] {
            push_discovered(&mut found, root.join(rel), TargetKind::IdeJs);
        }
        // Antigravity 2.4+ desktop: the auth/eligibility check moved out of
        // the Electron JS bundle into this Go language-server binary.
        push_discovered(
            &mut found,
            root.join("resources/bin/language_server"),
            TargetKind::CliBinary,
        );
    }

    found
}

pub fn inspect_target(path: &Path, kind: TargetKind) -> std::io::Result<TargetStatus> {
    let meta = fs::metadata(path)?;
    let patterns: [&[u8]; 3] = [
        INELIGIBLE_FROM as &[u8],
        INELIGIBLE_TO as &[u8],
        PROXY_VAR_LEGACY as &[u8],
    ];
    let counts = count_file_patterns(path, &patterns)?;
    let ineligible_count = counts[0];
    let inexigible_count = counts[1];
    let legacy_proxy_var_count = counts[2];

    let state = match kind {
        TargetKind::CliBinary => {
            if ineligible_count > 0 {
                PatchState::Unpatched
            } else if inexigible_count > 0 {
                if legacy_proxy_var_count > 0 {
                    PatchState::PatchedWithLegacyProxyVar
                } else {
                    PatchState::Patched
                }
            } else {
                PatchState::SignatureMissing
            }
        }
        TargetKind::IdeJs => {
            let has_bak = backup_path(path).is_file();
            if ineligible_count > 0 {
                PatchState::Unpatched
            } else if inexigible_count > 0 || has_bak {
                PatchState::Patched
            } else {
                PatchState::SignatureMissing
            }
        }
    };

    Ok(TargetStatus {
        path: path.display().to_string(),
        kind,
        size_bytes: meta.len(),
        state,
        ineligible_count,
        inexigible_count,
        legacy_proxy_var_count,
        has_backup: backup_path(path).is_file(),
    })
}

pub fn patch_target(path: &Path, kind: TargetKind) -> Result<PatchOutcome, String> {
    match kind {
        TargetKind::CliBinary => patch_cli_binary(path),
        TargetKind::IdeJs => patch_ide_js(path),
    }
}

pub fn unpatch_target(path: &Path, kind: TargetKind) -> Result<PatchOutcome, String> {
    match kind {
        TargetKind::CliBinary => {
            let mut data = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
            let replacements = replace_all_same_len(&mut data, INELIGIBLE_TO, INELIGIBLE_FROM);
            if replacements == 0 {
                return Ok(PatchOutcome {
                    target: path.display().to_string(),
                    changed: false,
                    replacements: 0,
                    restored_proxy_var: 0,
                    message: "Патч не обнаружен (уже оригинальный бинарник)".into(),
                });
            }
            write_atomic_preserve_mode(path, &data)
                .map_err(|e| format!("write {}: {e}", path.display()))?;
            Ok(PatchOutcome {
                target: path.display().to_string(),
                changed: true,
                replacements,
                restored_proxy_var: 0,
                message: format!("Откачено {replacements} вхождений"),
            })
        }
        TargetKind::IdeJs => {
            let bak = backup_path(path);
            if bak.is_file() {
                let raw = fs::read(&bak).map_err(|e| format!("read {}: {e}", bak.display()))?;
                write_atomic_preserve_mode(path, &raw)
                    .map_err(|e| format!("restore {}: {e}", path.display()))?;
                let _ = fs::remove_file(&bak);
                Ok(PatchOutcome {
                    target: path.display().to_string(),
                    changed: true,
                    replacements: 1,
                    restored_proxy_var: 0,
                    message: "Восстановлен оригинал из .ag_backup".into(),
                })
            } else {
                Ok(PatchOutcome {
                    target: path.display().to_string(),
                    changed: false,
                    replacements: 0,
                    restored_proxy_var: 0,
                    message: "Бэкап .ag_backup не найден".into(),
                })
            }
        }
    }
}

fn patch_cli_binary(path: &Path) -> Result<PatchOutcome, String> {
    let mut data = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let replacements = replace_all_same_len(&mut data, INELIGIBLE_FROM, INELIGIBLE_TO);
    let restored_proxy_var = replace_all_same_len(&mut data, PROXY_VAR_LEGACY, PROXY_VAR_ORIG);

    if replacements == 0 && restored_proxy_var == 0 {
        if count_subslice(&data, INELIGIBLE_TO) > 0 {
            return Ok(PatchOutcome {
                target: path.display().to_string(),
                changed: false,
                replacements: 0,
                restored_proxy_var: 0,
                message: "Уже пропатчен под vpn-split".into(),
            });
        }
        return Err("Сигнатура ineligible не найдена в бинарнике".into());
    }

    write_atomic_preserve_mode(path, &data)
        .map_err(|e| format!("write {}: {e}", path.display()))?;

    Ok(PatchOutcome {
        target: path.display().to_string(),
        changed: true,
        replacements,
        restored_proxy_var,
        message: format!(
            "Патч применён (ineligible->{replacements}, proxy_var->{restored_proxy_var})"
        ),
    })
}

fn patch_ide_js(path: &Path) -> Result<PatchOutcome, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if !raw.contains("ineligible") {
        return Ok(PatchOutcome {
            target: path.display().to_string(),
            changed: false,
            replacements: 0,
            restored_proxy_var: 0,
            message: if raw.contains("inexigible") {
                "JS уже пропатчен".into()
            } else {
                "Сигнатура ineligible в JS не найдена".into()
            },
        });
    }
    let bak = backup_path(path);
    if !bak.exists() {
        fs::copy(path, &bak).map_err(|e| format!("backup {}: {e}", bak.display()))?;
    }
    let count = raw.matches("ineligible").count();
    let patched = raw.replace("ineligible", "inexigible");
    write_atomic_preserve_mode(path, patched.as_bytes())
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(PatchOutcome {
        target: path.display().to_string(),
        changed: true,
        replacements: count,
        restored_proxy_var: 0,
        message: format!("JS пропатчен ({count} замен), создан .ag_backup"),
    })
}

pub fn legacy_hosts_present() -> bool {
    fs::read_to_string(SYSTEM_HOSTS_PATH)
        .map(|text| strip_legacy_hosts_block(&text).is_some())
        .unwrap_or(false)
}

/// Strip the `# BEGIN/END ANTIGRAVITY-BYPASS-RUSSIA` block from `/etc/hosts`
/// text. The legacy standalone bypass wrote it to pin the Antigravity gate
/// hosts to a fixed relay IP; left behind after moving to vpn-split it shadows
/// both glibc and mihomo (`use-hosts: true`) DNS, so gate traffic never
/// follows the VPN route. Lines outside the block are preserved verbatim.
pub fn strip_legacy_hosts_block(text: &str) -> Option<(String, usize)> {
    let mut out = String::with_capacity(text.len());
    let mut in_block = false;
    let mut removed = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if in_block {
            removed += 1;
            if trimmed == LEGACY_HOSTS_END {
                in_block = false;
            }
            continue;
        }
        if trimmed == LEGACY_HOSTS_BEGIN {
            in_block = true;
            removed += 1;
            continue;
        }
        // Stray END marker left by an interrupted rewrite: drop just the marker.
        if trimmed == LEGACY_HOSTS_END {
            removed += 1;
            continue;
        }
        out.push_str(line);
    }
    if removed == 0 {
        None
    } else {
        Some((out, removed))
    }
}

pub fn cleanup_legacy_hosts() -> Result<HostsCleanup, String> {
    cleanup_legacy_hosts_at(Path::new(SYSTEM_HOSTS_PATH))
}

pub fn cleanup_legacy_hosts_at(path: &Path) -> Result<HostsCleanup, String> {
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HostsCleanup {
                path: path.display().to_string(),
                changed: false,
                removed_lines: 0,
                backup: None,
                message: "Файл hosts не найден".into(),
            });
        }
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    let text = String::from_utf8_lossy(&raw);
    let Some((stripped, removed_lines)) = strip_legacy_hosts_block(&text) else {
        return Ok(HostsCleanup {
            path: path.display().to_string(),
            changed: false,
            removed_lines: 0,
            backup: None,
            message: "Legacy-блок ANTIGRAVITY-BYPASS-RUSSIA не найден".into(),
        });
    };
    let backup = hosts_backup_path(path);
    if !backup.exists() {
        fs::copy(path, &backup)
            .map_err(|err| format!("backup {}: {err}", backup.display()))?;
    }
    write_atomic_preserve_mode(path, stripped.as_bytes())
        .map_err(|err| format!("write {}: {err}", path.display()))?;

    Ok(HostsCleanup {
        path: path.display().to_string(),
        changed: true,
        removed_lines,
        backup: Some(backup.display().to_string()),
        message: format!("Удалён legacy-блок ANTIGRAVITY-BYPASS-RUSSIA ({removed_lines} строк)"),
    })
}

fn hosts_backup_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_os_string();
    s.push(".vpnsplit.bak");
    PathBuf::from(s)
}

pub fn cleanup_legacy_environment() -> bool {
    let env_file = legacy_env_file();
    let mut changed = false;
    if env_file.is_file() {
        let bak = env_file.with_extension("conf.bak-vpnsplit");
        if !bak.exists() {
            let _ = fs::copy(&env_file, &bak);
        }
        if fs::remove_file(&env_file).is_ok() {
            changed = true;
        }
    }
    let _ = Command::new("systemctl")
        .args(["--user", "unset-environment", "AG_LS_PROXY"])
        .status();
    changed
}

pub fn active_legacy_services() -> Vec<String> {
    let mut active = Vec::new();
    for unit in ["ag-unlocker-proxy.service", "ag-unlocker-watchdog.service"] {
        if let Ok(out) = Command::new("systemctl")
            .args(["--user", "is-active", unit])
            .output()
        {
            if String::from_utf8_lossy(&out.stdout).trim() == "active" {
                active.push(unit.to_string());
            }
        }
    }
    active
}

pub fn is_autopatch_enabled() -> bool {
    Command::new("systemctl")
        .args(["--user", "is-enabled", "vpn-split-antigravity.path"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "enabled")
        .unwrap_or(false)
}

pub fn inspect_gate_logs(max_events: usize) -> GateTelemetry {
    let log_dirs = [
        home_dir().join(".gemini/antigravity-cli/log"),
        home_dir().join(".config/Antigravity/logs"),
    ];
    let mut log_files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();

    for dir in log_dirs {
        collect_recent_logs(&dir, &mut log_files);
    }
    log_files.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut events = Vec::new();
    let mut account: Option<String> = None;
    let mut last_ok_stamp: Option<String> = None;
    let mut last_refusal_stamp: Option<String> = None;
    let mut ok_count = 0usize;
    let mut refusal_count = 0usize;

    // Inspect newest 5 log files (latest first)
    for (_, path) in log_files.into_iter().take(5) {
        let Ok(text) = read_tail_text(&path, LOG_TAIL_BYTES) else {
            continue;
        };
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("log")
            .to_string();

        for line in text.lines() {
            if let Some(ev) = classify_log_line(&fname, line) {
                match ev.kind {
                    GateEventKind::OAuth => {
                        if account.is_none() {
                            if let Some(idx) = line.find("authenticated successfully as ") {
                                account = Some(
                                    line[idx + "authenticated successfully as ".len()..]
                                        .trim()
                                        .to_string(),
                                );
                            }
                        }
                    }
                    GateEventKind::ResponseOk => {
                        ok_count += 1;
                        if last_ok_stamp.is_none() || Some(&ev.stamp) > last_ok_stamp.as_ref() {
                            last_ok_stamp = Some(ev.stamp.clone());
                        }
                    }
                    GateEventKind::RegionRefused => {
                        refusal_count += 1;
                        if last_refusal_stamp.is_none()
                            || Some(&ev.stamp) > last_refusal_stamp.as_ref()
                        {
                            last_refusal_stamp = Some(ev.stamp.clone());
                        }
                    }
                    GateEventKind::GateCall => {}
                }
                events.push(ev);
            }
        }
    }

    events.sort_by_key(|e| std::cmp::Reverse(e.stamp.clone()));
    events.truncate(max_events);

    let verdict = match (&last_ok_stamp, &last_refusal_stamp) {
        (Some(ok), Some(refusal)) => {
            if ok >= refusal {
                GateVerdict::Working
            } else {
                GateVerdict::RegionRefused
            }
        }
        (Some(_), None) => GateVerdict::Working,
        (None, Some(_)) => GateVerdict::RegionRefused,
        (None, None) => GateVerdict::Unknown,
    };

    GateTelemetry {
        verdict,
        account,
        last_ok_stamp,
        last_refusal_stamp,
        ok_count,
        refusal_count,
        recent_events: events,
    }
}

pub fn collect_status(max_events: usize) -> AntigravityStatus {
    let targets = discover_targets()
        .into_iter()
        .filter_map(|(path, kind)| inspect_target(&path, kind).ok())
        .collect();

    AntigravityStatus {
        targets,
        legacy_env_present: legacy_env_file().is_file(),
        legacy_services_active: active_legacy_services(),
        legacy_hosts_present: legacy_hosts_present(),
        autopatch_enabled: is_autopatch_enabled(),
        gate: inspect_gate_logs(max_events),
    }
}

fn collect_recent_logs(dir: &Path, out: &mut Vec<(std::time::SystemTime, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_recent_logs(&p, out);
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !(name.starts_with("cli-") || name.starts_with("acp-server-") || name.ends_with(".log")) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(mtime) = meta.modified() {
                out.push((mtime, p));
            }
        }
    }
}

fn read_tail_text(path: &Path, max_bytes: u64) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    if len > max_bytes {
        f.seek(SeekFrom::Start(len - max_bytes))?;
    }
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

pub fn classify_log_line(file: &str, line: &str) -> Option<GateLogEvent> {
    let lower = line.to_ascii_lowercase();
    let kind = if lower.contains("user location is not supported")
        || lower.contains("unsupported_location")
    {
        GateEventKind::RegionRefused
    } else if line.contains("streamGenerateContent") && line.contains("ResponseID:") {
        GateEventKind::ResponseOk
    } else if line.contains("OAuth: authenticated successfully as ") {
        GateEventKind::OAuth
    } else if lower.contains("cloudcode-pa.googleapis.com")
        && (line.contains("loadCodeAssist") || line.contains("fetchAvailableModels"))
    {
        GateEventKind::GateCall
    } else {
        return None;
    };

    let stamp = extract_glog_stamp(line).unwrap_or_else(|| "0000 00:00:00".into());
    Some(GateLogEvent {
        file: file.to_string(),
        stamp,
        kind,
        line: line.trim().to_string(),
    })
}

fn extract_glog_stamp(line: &str) -> Option<String> {
    // Format: I1217 01:32:49.812090 ...
    let b = line.as_bytes();
    if b.len() >= 15
        && matches!(b[0], b'I' | b'W' | b'E' | b'F')
        && b[1..5].iter().all(|c| c.is_ascii_digit())
        && b[5] == b' '
    {
        let end = line.find('.').unwrap_or(14).min(line.len());
        return Some(line[1..end].to_string());
    }
    None
}

fn backup_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_os_string();
    s.push(JS_BACKUP_EXT);
    PathBuf::from(s)
}

fn count_subslice(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || haystack.len() < needle.len() {
        return 0;
    }
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

/// Count several signatures in a large file without loading the whole binary
/// into memory. Status polling runs while the GUI language server is 285 MB
/// and the CLI binary is another 360 MB, so reading both in full every time is
/// wasteful. The overlap carry keeps signatures that cross a chunk boundary
/// counted exactly once.
fn count_file_patterns(path: &Path, patterns: &[&[u8]]) -> std::io::Result<Vec<usize>> {
    let mut file = File::open(path)?;
    let overlap = patterns
        .iter()
        .map(|p| p.len())
        .max()
        .unwrap_or(0)
        .saturating_sub(1);
    let mut counts = vec![0usize; patterns.len()];
    let mut carry = Vec::new();
    let mut buf = vec![0u8; 1024 * 1024];

    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let mut combined = Vec::with_capacity(carry.len() + n);
        combined.extend_from_slice(&carry);
        combined.extend_from_slice(&buf[..n]);
        for (idx, pattern) in patterns.iter().enumerate() {
            counts[idx] += count_subslice(&combined, pattern);
            counts[idx] -= count_subslice(&carry, pattern);
        }
        let keep = overlap.min(combined.len());
        carry.clear();
        carry.extend_from_slice(&combined[combined.len() - keep..]);
    }
    Ok(counts)
}

fn replace_all_same_len(data: &mut [u8], from: &[u8], to: &[u8]) -> usize {
    debug_assert_eq!(from.len(), to.len());
    if from.is_empty() || data.len() < from.len() {
        return 0;
    }
    let mut count = 0;
    let mut i = 0;
    while i + from.len() <= data.len() {
        if &data[i..i + from.len()] == from {
            data[i..i + to.len()].copy_from_slice(to);
            count += 1;
            i += from.len();
        } else {
            i += 1;
        }
    }
    count
}

fn write_atomic_preserve_mode(target: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut tmp_name = target.as_os_str().to_os_string();
    tmp_name.push(format!(".{}{}", std::process::id(), TEMP_SUFFIX));
    let tmp = PathBuf::from(tmp_name);

    if let Err(e) = fs::write(&tmp, data) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(target) {
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(meta.permissions().mode()));
        }
    }

    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn binary_patch_restores_proxy_var_and_preserves_exec_mode() {
        let dir = std::env::temp_dir().join(format!("vpnsplit-ag-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let bin = dir.join("agy");

        let payload = b"hello ineligible world ineligible and AG_LS_PROXY here";
        fs::write(&bin, payload).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        let st_before = inspect_target(&bin, TargetKind::CliBinary).unwrap();
        assert_eq!(st_before.state, PatchState::Unpatched);
        assert_eq!(st_before.ineligible_count, 2);

        let res = patch_target(&bin, TargetKind::CliBinary).unwrap();
        assert!(res.changed);
        assert_eq!(res.replacements, 2);
        assert_eq!(res.restored_proxy_var, 1);

        let mode = fs::metadata(&bin).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);

        let st_after = inspect_target(&bin, TargetKind::CliBinary).unwrap();
        assert_eq!(st_after.state, PatchState::Patched);
        assert_eq!(st_after.inexigible_count, 2);
        assert_eq!(st_after.legacy_proxy_var_count, 0);

        // Idempotent second run
        let res2 = patch_target(&bin, TargetKind::CliBinary).unwrap();
        assert!(!res2.changed);

        // Clean revert
        let unres = unpatch_target(&bin, TargetKind::CliBinary).unwrap();
        assert!(unres.changed);
        assert_eq!(
            inspect_target(&bin, TargetKind::CliBinary).unwrap().state,
            PatchState::Unpatched
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_gate_log_response_and_refusal() {
        let ok_line = "I1217 01:32:49.812090 1977 http_helpers.go:844] URL: https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse Trace: 0x1 ResponseID: abc";
        let ref_line = "E1217 01:30:10.100000 100 server.go:1] FAILED_PRECONDITION (code 400): User location is not supported for the API use";
        let ev1 = classify_log_line("cli.log", ok_line).unwrap();
        assert_eq!(ev1.kind, GateEventKind::ResponseOk);
        assert_eq!(ev1.stamp, "1217 01:32:49");

        let ev2 = classify_log_line("cli.log", ref_line).unwrap();
        assert_eq!(ev2.kind, GateEventKind::RegionRefused);
    }

    #[test]
    fn strips_only_the_legacy_hosts_block() {
        let original = "# header\n127.0.0.1 localhost\n# BEGIN ANTIGRAVITY-BYPASS-RUSSIA\n5.175.161.3 daily-cloudcode-pa.googleapis.com\n5.175.161.3 generativelanguage.googleapis.com\n# END ANTIGRAVITY-BYPASS-RUSSIA\n172.17.0.1 docker\n";
        let (stripped, removed) = strip_legacy_hosts_block(original).unwrap();
        assert_eq!(removed, 4);
        assert_eq!(
            stripped,
            "# header\n127.0.0.1 localhost\n172.17.0.1 docker\n"
        );
        assert!(strip_legacy_hosts_block(&stripped).is_none());
    }

    #[test]
    fn strips_truncated_legacy_hosts_block_to_eof() {
        let original = "127.0.0.1 localhost\n# BEGIN ANTIGRAVITY-BYPASS-RUSSIA\n5.175.161.3 daily-cloudcode-pa.googleapis.com\n";
        let (stripped, removed) = strip_legacy_hosts_block(original).unwrap();
        assert_eq!(removed, 2);
        assert_eq!(stripped, "127.0.0.1 localhost\n");
    }

    #[test]
    fn cleanup_removes_block_backs_up_and_keeps_mode() {
        let dir = std::env::temp_dir().join(format!("vpnsplit-hosts-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let hosts = dir.join("hosts");
        let payload = "127.0.0.1 localhost\n# BEGIN ANTIGRAVITY-BYPASS-RUSSIA\n5.175.161.3 aicode.googleapis.com\n# END ANTIGRAVITY-BYPASS-RUSSIA\n";
        fs::write(&hosts, payload).unwrap();
        fs::set_permissions(&hosts, fs::Permissions::from_mode(0o644)).unwrap();

        let res = cleanup_legacy_hosts_at(&hosts).unwrap();
        assert!(res.changed);
        assert_eq!(res.removed_lines, 3);
        assert_eq!(
            fs::read_to_string(hosts_backup_path(&hosts)).unwrap(),
            payload
        );
        assert_eq!(
            fs::read_to_string(&hosts).unwrap(),
            "127.0.0.1 localhost\n"
        );
        let mode = fs::metadata(&hosts).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);

        let again = cleanup_legacy_hosts_at(&hosts).unwrap();
        assert!(!again.changed);
        assert_eq!(again.removed_lines, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn counts_signatures_across_chunk_boundaries() {
        let dir = std::env::temp_dir().join(format!(
            "vpnsplit-count-test-{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let blob = dir.join("blob.bin");
        let mut data = vec![b'a'; 1024 * 1024 - 5];
        data.extend_from_slice(b"ineligible");
        data.extend_from_slice(b"....inexigible..AG_LS_PROXY..");
        data.extend_from_slice(b"ineligible");
        fs::write(&blob, &data).unwrap();

        let counts = count_file_patterns(
            &blob,
            &[
                INELIGIBLE_FROM as &[u8],
                INELIGIBLE_TO as &[u8],
                PROXY_VAR_LEGACY as &[u8],
            ],
        )
        .unwrap();
        assert_eq!(counts, vec![2, 1, 1]);

        let _ = fs::remove_dir_all(&dir);
    }
}

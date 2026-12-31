//! Shared domain model for the prototype.
//!
//! The shapes mirror crates/core/src/model.rs and the JSON emitted by
//! vpnsplitd, so UnixSocketDaemonClient can map daemon responses onto them
//! without an intermediate translation layer.

use std::fmt;

pub const APP_ID: &str = "io.github.vpnsplit.VpnSplit";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_SOCKET: &str = "/run/vpn-split/control.sock";

/// State of the tunnel as reported by the daemon.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Unconfigured,
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
    Stopping,
    Failed,
}

impl ConnectionState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unconfigured => "Нужна настройка",
            Self::Disconnected => "Отключено",
            Self::Connecting => "Подключение",
            Self::Connected => "Подключено",
            Self::Reconnecting => "Переподключение",
            Self::Stopping => "Остановка",
            Self::Failed => "Ошибка подключения",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Unconfigured => "Добавьте ссылку на подписку, ключ или Clash YAML, чтобы запустить туннель.",
            Self::Disconnected => "Трафик не направляется через сервер.",
            Self::Connecting => "Запуск ядра и выбор сервера.",
            Self::Connected => "Выбранные приложения и домены идут через туннель.",
            Self::Reconnecting => "Предыдущий сервер не ответил, выбирается новый.",
            Self::Stopping => "Туннель выключается, маршруты восстанавливаются.",
            Self::Failed => "Не удалось запустить ядро. Последняя ошибка показана ниже.",
        }
    }

    pub fn is_busy(self) -> bool {
        matches!(self, Self::Connecting | Self::Reconnecting | Self::Stopping)
    }

    pub fn is_connected(self) -> bool {
        matches!(self, Self::Connected | Self::Reconnecting)
    }
}

/// Product-level routing preset. Maps to app_scope plus a default route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModePreset {
    Selected,
    AllVpn,
    AllExcept,
    DirectFirst,
}

impl ModePreset {
    pub const ALL: [ModePreset; 4] = [
        ModePreset::Selected,
        ModePreset::AllVpn,
        ModePreset::AllExcept,
        ModePreset::DirectFirst,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Selected => "Выбранные приложения и домены",
            Self::AllVpn => "Всё через VPN",
            Self::AllExcept => "Всё, кроме выбранных",
            Self::DirectFirst => "Напрямую, VPN при сбое",
        }
    }

    /// Compact label for combo rows, where the full label would be truncated.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Selected => "Выбранные",
            Self::AllVpn => "Всё через VPN",
            Self::AllExcept => "Всё кроме",
            Self::DirectFirst => "Напрямую",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Selected => "Через туннель идут только приложения и домены из списка. Остальное — напрямую.",
            Self::AllVpn => "Весь трафик идёт через туннель, кроме прямого списка и российских доменов.",
            Self::AllExcept => "Всё идёт через туннель, кроме исключённых приложений и доменов.",
            Self::DirectFirst => {
                "Трафик идёт напрямую; туннель используется только при сбое прямого соединения."
            }
        }
    }

    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::AllVpn,
            2 => Self::AllExcept,
            3 => Self::DirectFirst,
            _ => Self::Selected,
        }
    }

    pub fn to_index(self) -> u32 {
        match self {
            Self::Selected => 0,
            Self::AllVpn => 1,
            Self::AllExcept => 2,
            Self::DirectFirst => 3,
        }
    }
}

/// Learning aggressiveness. Confidence is advisory only, there is no TTL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearningMode {
    Off,
    Normal,
    Aggressive,
}

impl LearningMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Выкл.",
            Self::Normal => "Обычное",
            Self::Aggressive => "Агрессивное",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Off => "Записываются только ручные правила.",
            Self::Normal => "Одна ошибка временно меняет изученный маршрут до успешной проверки.",
            Self::Aggressive => "Кратковременные сбои сразу переводят домен на другой маршрут.",
        }
    }

    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::Normal,
            2 => Self::Aggressive,
            _ => Self::Off,
        }
    }

    pub fn to_index(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Normal => 1,
            Self::Aggressive => 2,
        }
    }
}

/// Destination route. Serialized lowercase, exactly like the daemon expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Direct,
    Proxy,
    Block,
}

impl Route {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Proxy => "proxy",
            Self::Block => "block",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Direct => "Напрямую",
            Self::Proxy => "Через VPN",
            Self::Block => "Заблокировано",
        }
    }

    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::Direct,
            2 => Self::Block,
            _ => Self::Proxy,
        }
    }

    pub fn to_index(self) -> u32 {
        match self {
            Self::Proxy => 0,
            Self::Direct => 1,
            Self::Block => 2,
        }
    }
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    Domain,
    Ip,
}

impl RuleKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Domain => "домен",
            Self::Ip => "IP",
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSource {
    Manual,
    Learned,
    GeoSite,
    Default,
}

impl RuleSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "вручную",
            Self::Learned => "изучено",
            Self::GeoSite => "геосайт",
            Self::Default => "по умолчанию",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TrafficStats {
    pub up_total: u64,
    pub down_total: u64,
    pub up_rate: u64,
    pub down_rate: u64,
}

/// Snapshot of the daemon state used by the dashboard.
#[derive(Debug, Clone)]
pub struct Status {
    pub connection: ConnectionState,
    pub configured: bool,
    pub nft_available: bool,
    pub preset: ModePreset,
    pub server: Option<String>,
    pub server_group: Option<String>,
    pub latency_ms: Option<u32>,
    pub traffic: TrafficStats,
    pub ipv6_blocked: bool,
    pub fail_open: bool,
    pub tun_device: String,
    pub uptime_secs: Option<u64>,
    pub daemon_version: Option<String>,
    pub last_error: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            connection: ConnectionState::Disconnected,
            configured: true,
            nft_available: true,
            preset: ModePreset::Selected,
            server: None,
            server_group: None,
            latency_ms: None,
            traffic: TrafficStats::default(),
            ipv6_blocked: true,
            fail_open: true,
            tun_device: "vpnsplit0".to_string(),
            uptime_secs: None,
            daemon_version: None,
            last_error: None,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppSource {
    Seed,
    Manual,
    Suggested,
}

impl AppSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Seed => "встроено",
            Self::Manual => "вручную",
            Self::Suggested => "рекомендовано",
        }
    }
}

/// One entry of the include list. Maps to vpnsplit_core::model::AppRule.
#[derive(Debug, Clone)]
pub struct AppEntry {
    pub id: String,
    pub display_name: String,
    pub process_names: Vec<String>,
    pub path_regex: Vec<String>,
    pub enabled: bool,
    pub source: AppSource,
    pub last_seen: Option<String>,
}

impl AppEntry {
    pub fn matcher_summary(&self) -> String {
        let mut parts = self.process_names.clone();
        parts.extend(self.path_regex.iter().cloned());
        if parts.is_empty() {
            "нет условия".to_string()
        } else {
            parts.join("  ")
        }
    }
}

/// Payload for apps_add. The id is stable and chosen by the caller because the
/// daemon stores it as the rule key inside the apps provider.
#[derive(Debug, Clone)]
pub struct NewApp {
    pub id: String,
    pub display_name: String,
    pub process_names: Vec<String>,
    pub path_regex: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub exe: String,
    pub flatpak_id: Option<String>,
    pub helper: bool,
    pub already_added: bool,
}

impl ProcessInfo {
    pub fn subtitle(&self) -> String {
        match &self.flatpak_id {
            Some(id) => format!("pid {}  {}  flatpak {}", self.pid, self.exe, id),
            None => format!("pid {}  {}", self.pid, self.exe),
        }
    }
}

/// A destination rule, learned or pinned.
#[derive(Debug, Clone)]
pub struct DestinationRule {
    pub key: String,
    pub kind: RuleKind,
    pub route: Route,
    pub source: RuleSource,
    pub pinned: bool,
    pub confidence: f64,
    pub last_error: Option<String>,
    pub last_error_at: Option<i64>,
    pub updated_at: i64,
}

impl DestinationRule {
    pub fn subtitle(&self) -> String {
        let mut text = format!(
            "{}  {}  уверенность {:.0}%",
            self.kind.label(),
            self.source.label(),
            self.confidence * 100.0
        );
        if let Some(error) = &self.last_error {
            text.push_str("  последняя ошибка: ");
            text.push_str(error);
        }
        text
    }
}

/// One automatically learned rule, as shown in the Learning tab.
#[derive(Debug, Clone)]
pub struct LearnedEntry {
    pub key: String,
    pub route: Route,
    pub confidence: f64,
    pub last_error: Option<String>,
    pub last_error_at: Option<i64>,
    pub updated_at: i64,
    pub frozen: bool,
    pub frozen_until: Option<i64>,
    pub switches_24h: usize,
}

/// One entry of the learning history.
#[derive(Debug, Clone)]
pub struct LearningEvent {
    pub key: String,
    pub route: Option<Route>,
    pub outcome: String,
    pub error_class: Option<String>,
    pub destination: Option<String>,
    pub process: Option<String>,
    pub ts: i64,
}

impl LearningEvent {
    pub fn action_label(&self) -> String {
        match self.outcome.as_str() {
            "failure" => "Сбой".to_string(),
            "probe_ok" => "Проверка альтернативы: успешно".to_string(),
            "probe_fail" => "Проверка альтернативы: ошибка".to_string(),
            "switch" => "Маршрут изменён".to_string(),
            "freeze" => "Обучение заморожено".to_string(),
            other => other.to_string(),
        }
    }
}

/// Result of a bulk domains_add_many call.
#[derive(Debug, Clone, Default)]
pub struct BulkAddResult {
    pub added: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct NewDomain {
    pub key: String,
    pub route: Route,
    pub pinned: bool,
}

#[derive(Debug, Clone)]
pub struct ServerEntry {
    pub id: String,
    pub display_name: String,
    pub protocol: String,
    pub host: String,
    pub port: u16,
    pub group: String,
    pub latency_ms: Option<u32>,
    pub available: bool,
    pub selected: bool,
    pub placeholder: bool,
}

impl ServerEntry {
    pub fn subtitle(&self) -> String {
        if self.placeholder {
            format!("{}  заглушка  {}", self.protocol, self.host)
        } else {
            format!(
                "{}  {}:{}  группа {}",
                self.protocol, self.host, self.port, self.group
            )
        }
    }
}

/// Values parsed from the subscription-userinfo response header.
#[derive(Debug, Clone, Default)]
pub struct SubscriptionInfo {
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub expire_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub url_masked: String,
    pub server_count: usize,
}

impl SubscriptionInfo {
    pub fn used_fraction(&self) -> f64 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.used_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
        }
    }
}

#[derive(Debug, Clone)]
pub struct RoutingSettings {
    pub preset: ModePreset,
    pub ru_direct: bool,
    pub learning: LearningMode,
    pub default_route: Route,
    pub ipv6_blocked: bool,
    pub fail_open: bool,
}

impl Default for RoutingSettings {
    fn default() -> Self {
        Self {
            preset: ModePreset::Selected,
            ru_direct: true,
            learning: LearningMode::Normal,
            default_route: Route::Proxy,
            ipv6_blocked: true,
            fail_open: true,
        }
    }
}

/// Preview returned by `subscription_validate` / `subscription_set`.
#[derive(Debug, Clone, Default)]
pub struct SubscriptionPreview {
    pub is_url: bool,
    pub url_masked: String,
    pub server_count: usize,
    pub protocols: Vec<String>,
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub expire_at: Option<i64>,
}

/// Editable settings.
#[derive(Debug, Clone)]
pub struct AppSettings {
    pub subscription_url_masked: String,
    pub subscription_url_set: bool,
    pub hwid: String,
    pub subscription_profile: String,
    pub subscription_user_agent: String,
    pub refresh_hours: u32,
    pub direct_dns: String,
    pub proxy_dns: String,
    pub ipv6_blocked: bool,
    pub geodata_auto_update: bool,
    pub geodata_update_hours: u32,
    pub nft_available: bool,
    pub fail_open: bool,
    pub api_secret_set: bool,
    pub core_path: String,
    pub socket_path: String,
    pub config_path: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            subscription_url_masked: String::new(),
            subscription_url_set: false,
            hwid: String::new(),
            subscription_profile: "incy".to_string(),
            subscription_user_agent: String::new(),
            refresh_hours: 6,
            direct_dns: "https://1.1.1.1/dns-query".to_string(),
            proxy_dns: "https://1.1.1.1/dns-query".to_string(),
            ipv6_blocked: true,
            geodata_auto_update: true,
            geodata_update_hours: 168,
            nft_available: true,
            fail_open: true,
            api_secret_set: true,
            core_path: "/usr/local/libexec/vpn-split/mihomo".to_string(),
            socket_path: DEFAULT_SOCKET.to_string(),
            config_path: "/etc/vpn-split/config.toml".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warning,
    Error,
}

impl LogLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "инфо",
            Self::Warning => "предупреждение",
            Self::Error => "ошибка",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    Connection,
    Rule,
    App,
    Subscription,
    Daemon,
}

impl LogKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connection => "соединение",
            Self::Rule => "правило",
            Self::App => "приложение",
            Self::Subscription => "подписка",
            Self::Daemon => "демон",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub at: String,
    pub level: LogLevel,
    pub kind: LogKind,
    pub message: String,
    pub detail: String,
}

/// Filters exposed by the Logs screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFilter {
    All,
    Errors,
    Learned,
    Apps,
}

impl LogFilter {
    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::Errors,
            2 => Self::Learned,
            3 => Self::Apps,
            _ => Self::All,
        }
    }

    pub fn matches(self, entry: &LogEntry) -> bool {
        match self {
            Self::All => true,
            Self::Errors => matches!(entry.level, LogLevel::Error | LogLevel::Warning),
            Self::Learned => entry.kind == LogKind::Rule,
            Self::Apps => entry.kind == LogKind::App,
        }
    }
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["Б", "КБ", "МБ", "ГБ", "ТБ"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes, UNITS[0])
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

pub fn format_rate(bytes_per_second: u64) -> String {
    format!("{}/с", format_bytes(bytes_per_second))
}

pub fn format_duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    if hours > 0 {
        format!("{} ч {} мин", hours, minutes)
    } else if minutes > 0 {
        format!("{} мин", minutes)
    } else {
        format!("{} с", seconds)
    }
}

/// Civil date from a Unix timestamp, without pulling in chrono.
pub fn format_epoch_date(epoch: i64) -> String {
    let days = epoch.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{:04}-{:02}-{:02}", year, month, day)
}

/// Parse a pasted domain/IP list: one per line, or comma/semicolon/space
/// separated. `#` starts a comment. Duplicates are removed, order preserved.
pub fn parse_domain_list(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in input.lines() {
        let line = line.split('#').next().unwrap_or("");
        for token in line.split([',', ';', ' ', '\t', '\r']) {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            if seen.insert(token.to_ascii_lowercase()) {
                out.push(token.to_string());
            }
        }
    }
    out
}

/// Turn a display name into a stable rule id: "AyuGram Desktop" -> "ayugram-desktop".
pub fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "приложение".to_string()
    } else {
        trimmed
    }
}

/// Escape a literal path for use inside process-path-regex.
pub fn escape_regex(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        if "\\^$.|?*+()[]{}".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_human_readable() {
        assert_eq!(format_bytes(512), "512 Б");
        assert_eq!(format_bytes(2048), "2.0 КБ");
        assert_eq!(format_bytes(5 * 1024 * 1024 * 1024), "5.0 ГБ");
    }

    #[test]
    fn epoch_dates_are_iso() {
        assert_eq!(format_epoch_date(0), "1970-01-01");
        assert_eq!(format_epoch_date(1_800_000_000), "2027-01-15");
    }

    #[test]
    fn parses_domain_lists() {
        let parsed = parse_domain_list("example.com\n# comment\nfoo.org, bar.net;baz.io\n");
        assert_eq!(parsed, vec!["example.com", "foo.org", "bar.net", "baz.io"]);
        assert_eq!(parse_domain_list("a.com a.com").len(), 1);
    }

    #[test]
    fn slugs_are_stable() {
        assert_eq!(slugify("AyuGram Desktop"), "ayugram-desktop");
        assert_eq!(slugify("  ???  "), "приложение");
    }
}

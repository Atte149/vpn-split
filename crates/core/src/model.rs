use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Proxy protocol as understood by the subscription and the mihomo generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Vless,
    Hysteria2,
    Vmess,
    Trojan,
    Shadowsocks,
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Vless => "vless",
            Self::Hysteria2 => "hysteria2",
            Self::Vmess => "vmess",
            Self::Trojan => "trojan",
            Self::Shadowsocks => "ss",
        };
        f.write_str(s)
    }
}

/// Transport layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    #[default]
    Tcp,
    Xhttp,
    Ws,
    Grpc,
    HttpUpgrade,
    Quic,
}

impl Transport {
    pub fn from_uri(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "xhttp" | "splithttp" => Self::Xhttp,
            "ws" | "websocket" => Self::Ws,
            "grpc" => Self::Grpc,
            "httpupgrade" => Self::HttpUpgrade,
            "quic" => Self::Quic,
            _ => Self::Tcp,
        }
    }
}

/// TLS / REALITY.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    None,
    #[default]
    Tls,
    Reality,
}

impl Security {
    pub fn from_uri(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "reality" => Self::Reality,
            "none" => Self::None,
            _ => Self::Tls,
        }
    }
}

/// xhttp-specific options. `extra` keeps unknown provider keys so the config
/// generator can map the known ones and ignore the rest.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct XhttpOptions {
    pub path: Option<String>,
    pub host: Option<String>,
    pub mode: Option<String>,
    #[serde(default)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// A parsed server. `id` is the stable internal name (`srv-01`) used in
/// mihomo rule strings; `display_name` is what the UI shows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Server {
    pub id: String,
    pub display_name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    /// UUID for VLESS/VMess, password for Hysteria2/Trojan/SS.
    pub secret: String,
    pub transport: Transport,
    pub security: Security,
    pub sni: Option<String>,
    pub alpn: Vec<String>,
    pub fingerprint: Option<String>,
    pub flow: Option<String>,
    pub reality_public_key: Option<String>,
    pub reality_short_id: Option<String>,
    pub xhttp: Option<XhttpOptions>,
    pub udp: bool,
    /// Raw `fm` (Incy finalmask) is kept for diagnostics only. mihomo does
    /// not support it; the generator ignores it deliberately.
    pub fragment: Option<serde_json::Value>,
    #[serde(default)]
    pub cipher: Option<String>,
    #[serde(default)]
    pub alter_id: Option<u16>,
    #[serde(default)]
    pub ws_path: Option<String>,
    #[serde(default)]
    pub ws_host: Option<String>,
    #[serde(default)]
    pub grpc_service: Option<String>,
    #[serde(default)]
    pub skip_cert_verify: bool,
}

/// Compatible client header profile used when fetching subscriptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubscriptionProfile {
    #[default]
    Incy,
    Happ,
    Custom,
}

impl SubscriptionProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incy => "incy",
            Self::Happ => "happ",
            Self::Custom => "custom",
        }
    }

    pub fn from_str_lossy(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "happ" => Self::Happ,
            "custom" => Self::Custom,
            _ => Self::Incy,
        }
    }
}

impl Server {
    pub fn is_placeholder(&self) -> bool {
        self.host.is_empty()
            || self.host == "virtual"
            || self.host == "0.0.0.0"
            || self.port == 0
            || self.port == 1
    }
}

/// A destination route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    Direct,
    Proxy,
    Block,
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Direct => f.write_str("direct"),
            Self::Proxy => f.write_str("proxy"),
            Self::Block => f.write_str("block"),
        }
    }
}

impl Route {
    pub fn opposite(self) -> Self {
        match self {
            Self::Direct => Self::Proxy,
            Self::Proxy => Self::Direct,
            Self::Block => Self::Block,
        }
    }
}

/// How destination rules are stored and evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleKind {
    Domain,
    Ip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleSource {
    Manual,
    Learned,
    GeoSite,
    Default,
}

/// A learned or manually pinned destination.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedRule {
    /// `example.com` or `1.2.3.0/24`.
    pub key: String,
    pub kind: RuleKind,
    pub route: Route,
    pub source: RuleSource,
    pub pinned: bool,
    /// 0.0..1.0, display/sorting only. There is no TTL by product decision.
    pub confidence: f64,
    pub last_error: Option<String>,
    pub last_error_at: Option<i64>,
    pub updated_at: i64,
}

/// App include/exclude rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRule {
    pub id: String,
    pub display_name: String,
    pub process_names: Vec<String>,
    pub process_path_regex: Vec<String>,
    pub enabled: bool,
}

impl AppRule {
    /// Native AyuGram: process `AyuGram`, binary under `~/.local/bin/ayugram`.
    pub fn ayugram() -> Self {
        Self {
            id: "ayugram".into(),
            display_name: "AyuGram".into(),
            process_names: vec!["AyuGram".into(), "ag_proxy".into()],
            process_path_regex: vec![r".*[Aa]yu[Gg]ram.*".into()],
            enabled: true,
        }
    }

    /// Telegram Desktop under Flatpak: the inner process is `Telegram`,
    /// not `bwrap`.
    pub fn flatpak_telegram() -> Self {
        Self {
            id: "telegram".into(),
            display_name: "Telegram".into(),
            process_names: vec![
                "Telegram".into(),
                "telegram-desktop".into(),
                "org.telegram.desktop".into(),
            ],
            process_path_regex: vec![r"^/app/bin/Telegram$".into()],
            enabled: true,
        }
    }
}

/// Global mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppScope {
    All,
    Include,
    Exclude,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LearningMode {
    Off,
    Normal,
    Aggressive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeSettings {
    pub app_scope: AppScope,
    pub default_route: Route,
    pub ru_direct: bool,
    pub learning: LearningMode,
}

impl Default for ModeSettings {
    fn default() -> Self {
        Self {
            // Product default: only selected apps are tunneled.
            app_scope: AppScope::Include,
            default_route: Route::Proxy,
            ru_direct: true,
            learning: LearningMode::Normal,
        }
    }
}

/// Configuration of the local mihomo instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfig {
    pub mixed_port: u16,
    pub api_port: u16,
    pub api_secret: String,
    pub tun_device: String,
    pub tun_enable: bool,
    pub ipv6: bool,
    /// DNS used for direct exits. `#DIRECT` is appended by the generator.
    pub direct_dns: Vec<String>,
    /// DNS used for proxied destinations.
    pub proxy_dns: Vec<String>,
    pub geodata_mode: bool,
    /// IP ranges that always bypass the tunnel (LAN, loopback, management).
    pub management_bypass: Vec<String>,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            mixed_port: 7890,
            api_port: 9090,
            api_secret: String::new(),
            tun_device: "vpnsplit0".into(),
            tun_enable: true,
            ipv6: false,
            direct_dns: vec!["https://1.1.1.1/dns-query".into()],
            proxy_dns: vec!["https://1.1.1.1/dns-query".into()],
            geodata_mode: true,
            management_bypass: vec![
                "127.0.0.0/8".into(),
                "192.168.0.0/16".into(),
                "10.0.0.0/8".into(),
                "172.16.0.0/12".into(),
                "169.254.0.0/16".into(),
            ],
        }
    }
}

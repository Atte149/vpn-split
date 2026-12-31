use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::{Protocol, Security, Server, SubscriptionProfile, Transport, XhttpOptions};
use crate::uri::{parse_uri, UriError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionHeaders {
    pub user_agent: String,
    pub hwid: String,
    pub device_os: String,
    pub ver_os: String,
    pub device_model: String,
    pub app_version: String,
}

fn detect_os_version() -> String {
    if let Ok(content) = std::fs::read_to_string("/etc/os-release") {
        for line in content.lines() {
            if let Some(val) = line.strip_prefix("PRETTY_NAME=") {
                return val.trim().trim_matches('"').to_string();
            }
        }
    }
    "Linux".into()
}

impl SubscriptionHeaders {
    /// Build compatible client headers for providers that gate subscriptions by
    /// User-Agent / device headers (Incy, Happ, or a custom User-Agent).
    pub fn for_profile(
        profile: SubscriptionProfile,
        hwid: String,
        custom_user_agent: Option<&str>,
    ) -> Self {
        let ver_os = detect_os_version();
        match profile {
            SubscriptionProfile::Incy => Self {
                user_agent: "Incy/3.2.2".into(),
                hwid,
                device_os: "linux".into(),
                ver_os,
                device_model: "Linux".into(),
                app_version: "3.2.2".into(),
            },
            SubscriptionProfile::Happ => Self {
                user_agent: "Happ/3.0.0".into(),
                hwid,
                device_os: "linux".into(),
                ver_os,
                device_model: "Linux".into(),
                app_version: "3.0.0".into(),
            },
            SubscriptionProfile::Custom => {
                let ua = custom_user_agent
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Incy/3.2.2")
                    .to_string();
                let app_version = ua
                    .split_once('/')
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_else(|| "3.2.2".into());
                Self {
                    user_agent: ua,
                    hwid,
                    device_os: "linux".into(),
                    ver_os,
                    device_model: "Linux".into(),
                    app_version,
                }
            }
        }
    }
}

impl Default for SubscriptionHeaders {
    fn default() -> Self {
        Self::for_profile(SubscriptionProfile::Incy, String::new(), None)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserInfo {
    pub upload: u64,
    pub download: u64,
    pub total: u64,
    pub expire: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subscription {
    pub servers: Vec<Server>,
    pub userinfo: UserInfo,
    pub raw_body: String,
}

#[derive(Debug, Error)]
pub enum SubscriptionError {
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("subscription body is not valid base64/URI list/Clash YAML")]
    Decode,
    #[error("provider reports the device limit: {0}")]
    DeviceLimit(String),
    #[error("provider rejected the client: {0}")]
    UnsupportedClient(String),
    #[error("subscription contains no usable servers")]
    NoServers,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Classification of user-supplied subscription input.
#[derive(Debug, Clone)]
pub enum SubscriptionInput {
    Url(String),
    Inline(Subscription),
}

/// Determine whether the user entered an HTTP(S) subscription URL or pasted
/// raw proxy URI(s), base64, or Clash/Mihomo YAML directly.
pub fn parse_input(input: &str) -> Result<SubscriptionInput, SubscriptionError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(SubscriptionError::NoServers);
    }
    if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && !trimmed.contains('\n')
        && !trimmed.contains(' ')
    {
        return Ok(SubscriptionInput::Url(trimmed.to_string()));
    }
    Ok(SubscriptionInput::Inline(parse_body(trimmed, None)?))
}

impl SubscriptionHeaders {
    pub fn apply(&self, request: ureq::Request) -> ureq::Request {
        request
            .set("User-Agent", &self.user_agent)
            .set("x-hwid", &self.hwid)
            .set("x-device-os", &self.device_os)
            .set("x-ver-os", &self.ver_os)
            .set("x-device-model", &self.device_model)
            .set("x-app-version", &self.app_version)
    }
}

pub fn fetch(url: &str, headers: &SubscriptionHeaders) -> Result<Subscription, SubscriptionError> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(10))
        .build();
    fetch_with_agent(&agent, url, headers)
}

/// Fetch through a custom resolver (mihomo DNS after the tunnel is up).
pub fn fetch_with_resolver<R>(
    url: &str,
    headers: &SubscriptionHeaders,
    resolver: R,
) -> Result<Subscription, SubscriptionError>
where
    R: ureq::Resolver + 'static,
{
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(10))
        .resolver(resolver)
        .build();
    fetch_with_agent(&agent, url, headers)
}

fn fetch_with_agent(
    agent: &ureq::Agent,
    url: &str,
    headers: &SubscriptionHeaders,
) -> Result<Subscription, SubscriptionError> {
    let request = headers.apply(agent.get(url));
    let response = request
        .call()
        .map_err(|e| SubscriptionError::Http(e.to_string()))?;
    let userinfo = response
        .header("subscription-userinfo")
        .map(ToOwned::to_owned);
    let body = response
        .into_string()
        .map_err(|e| SubscriptionError::Http(e.to_string()))?;
    parse_body(&body, userinfo.as_deref())
}

pub fn parse_body(
    body: &str,
    userinfo_header: Option<&str>,
) -> Result<Subscription, SubscriptionError> {
    let trimmed = body.trim();
    if looks_like_clash_yaml(trimmed) {
        if let Ok(mut servers) = parse_clash_yaml(trimmed) {
            if servers.is_empty() {
                return Err(SubscriptionError::NoServers);
            }
            assign_server_ids(&mut servers);
            return Ok(Subscription {
                servers,
                userinfo: parse_userinfo(userinfo_header.unwrap_or("")),
                raw_body: body.to_string(),
            });
        }
    }

    let text = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        let cleaned = trimmed.replace(['\r', '\n', ' '], "");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&cleaned)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&cleaned))
            .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(&cleaned))
            .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&cleaned))
            .map_err(|_| SubscriptionError::Decode)?;
        let decoded = String::from_utf8(decoded).map_err(|_| SubscriptionError::Decode)?;
        if looks_like_clash_yaml(&decoded) {
            if let Ok(mut servers) = parse_clash_yaml(&decoded) {
                if servers.is_empty() {
                    return Err(SubscriptionError::NoServers);
                }
                assign_server_ids(&mut servers);
                return Ok(Subscription {
                    servers,
                    userinfo: parse_userinfo(userinfo_header.unwrap_or("")),
                    raw_body: decoded,
                });
            }
        }
        decoded
    };

    let mut servers = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.contains("Достигнут лимит устройств") {
            return Err(SubscriptionError::DeviceLimit(line.into()));
        }
        if line.contains("Приложение не поддерживается") {
            return Err(SubscriptionError::UnsupportedClient(line.into()));
        }
        match parse_uri(line) {
            Ok(server) => servers.push(server),
            Err(UriError::UnsupportedScheme(_)) | Err(UriError::Placeholder) => continue,
            Err(_) => continue,
        }
    }

    if servers.is_empty() {
        // A single placeholder is how the provider reports a device limit
        // without a readable message in some builds.
        if text.contains("лимит") || text.contains("limit") {
            return Err(SubscriptionError::DeviceLimit(
                text.lines().next().unwrap_or("").into(),
            ));
        }
        return Err(SubscriptionError::NoServers);
    }

    assign_server_ids(&mut servers);

    Ok(Subscription {
        servers,
        userinfo: parse_userinfo(userinfo_header.unwrap_or("")),
        raw_body: body.to_string(),
    })
}

fn looks_like_clash_yaml(text: &str) -> bool {
    text.lines().any(|line| {
        let t = line.trim_start();
        t == "proxies:" || t.starts_with("proxies: ") || t.starts_with("proxies:[")
    })
}

fn yaml_str(map: &serde_yaml::Mapping, key: &str) -> Option<String> {
    map.get(serde_yaml::Value::from(key)).and_then(|v| match v {
        serde_yaml::Value::String(s) => {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_string())
        }
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn yaml_u16(map: &serde_yaml::Mapping, key: &str) -> Option<u16> {
    map.get(serde_yaml::Value::from(key)).and_then(|v| match v {
        serde_yaml::Value::Number(n) => n.as_u64().and_then(|x| u16::try_from(x).ok()),
        serde_yaml::Value::String(s) => s.trim().parse::<u16>().ok(),
        _ => None,
    })
}

fn yaml_bool(map: &serde_yaml::Mapping, key: &str) -> Option<bool> {
    map.get(serde_yaml::Value::from(key))
        .and_then(|v| v.as_bool())
}

fn yaml_string_list(map: &serde_yaml::Mapping, key: &str) -> Vec<String> {
    map.get(serde_yaml::Value::from(key))
        .and_then(|v| v.as_sequence())
        .map(|seq| {
            seq.iter()
                .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn yaml_nested_map<'a>(map: &'a serde_yaml::Mapping, key: &str) -> Option<&'a serde_yaml::Mapping> {
    map.get(serde_yaml::Value::from(key))
        .and_then(|v| v.as_mapping())
}

fn parse_clash_yaml(text: &str) -> Result<Vec<Server>, SubscriptionError> {
    let doc: serde_yaml::Value =
        serde_yaml::from_str(text).map_err(|_| SubscriptionError::Decode)?;
    let proxies = doc
        .get("proxies")
        .and_then(|v| v.as_sequence())
        .ok_or(SubscriptionError::Decode)?;

    let mut servers = Vec::new();
    for entry in proxies {
        let Some(map) = entry.as_mapping() else {
            continue;
        };
        let Some(kind) = yaml_str(map, "type").map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        let Some(host) = yaml_str(map, "server") else {
            continue;
        };
        let Some(port) = yaml_u16(map, "port") else {
            continue;
        };
        let display_name = yaml_str(map, "name").unwrap_or_else(|| format!("{host}:{port}"));
        let udp = yaml_bool(map, "udp").unwrap_or(true);
        let skip_cert_verify = yaml_bool(map, "skip-cert-verify").unwrap_or(false);
        let alpn = yaml_string_list(map, "alpn");
        let fingerprint = yaml_str(map, "client-fingerprint");
        let transport = yaml_str(map, "network")
            .map(|n| Transport::from_uri(&n))
            .unwrap_or(Transport::Tcp);
        let ws_opts = yaml_nested_map(map, "ws-opts");
        let ws_path = ws_opts.and_then(|o| yaml_str(o, "path"));
        let ws_host = ws_opts
            .and_then(|o| yaml_nested_map(o, "headers"))
            .and_then(|h| yaml_str(h, "Host").or_else(|| yaml_str(h, "host")));
        let grpc_service =
            yaml_nested_map(map, "grpc-opts").and_then(|o| yaml_str(o, "grpc-service-name"));
        let reality_opts = yaml_nested_map(map, "reality-opts");
        let reality_public_key = reality_opts.and_then(|o| yaml_str(o, "public-key"));
        let reality_short_id = reality_opts.and_then(|o| yaml_str(o, "short-id"));

        let server = match kind.as_str() {
            "vless" => {
                let Some(uuid) = yaml_str(map, "uuid") else {
                    continue;
                };
                let security = if reality_public_key.is_some() {
                    Security::Reality
                } else if yaml_bool(map, "tls").unwrap_or(false) {
                    Security::Tls
                } else {
                    Security::None
                };
                let xhttp = yaml_nested_map(map, "xhttp-opts").map(|o| XhttpOptions {
                    path: yaml_str(o, "path"),
                    host: yaml_str(o, "host"),
                    mode: yaml_str(o, "mode"),
                    extra: Default::default(),
                });
                Server {
                    id: String::new(),
                    display_name,
                    protocol: Protocol::Vless,
                    host,
                    port,
                    secret: uuid,
                    transport,
                    security,
                    sni: yaml_str(map, "servername").or_else(|| yaml_str(map, "sni")),
                    alpn,
                    fingerprint,
                    flow: yaml_str(map, "flow"),
                    reality_public_key,
                    reality_short_id,
                    xhttp,
                    udp,
                    fragment: None,
                    cipher: None,
                    alter_id: None,
                    ws_path,
                    ws_host,
                    grpc_service,
                    skip_cert_verify,
                }
            }
            "hysteria2" | "hy2" => {
                let Some(password) = yaml_str(map, "password") else {
                    continue;
                };
                Server {
                    id: String::new(),
                    display_name,
                    protocol: Protocol::Hysteria2,
                    host,
                    port,
                    secret: password,
                    transport: Transport::Tcp,
                    security: Security::Tls,
                    sni: yaml_str(map, "sni"),
                    alpn,
                    fingerprint,
                    flow: None,
                    reality_public_key: None,
                    reality_short_id: None,
                    xhttp: None,
                    udp,
                    fragment: None,
                    cipher: None,
                    alter_id: None,
                    ws_path: None,
                    ws_host: None,
                    grpc_service: None,
                    skip_cert_verify,
                }
            }
            "trojan" => {
                let Some(password) = yaml_str(map, "password") else {
                    continue;
                };
                Server {
                    id: String::new(),
                    display_name,
                    protocol: Protocol::Trojan,
                    host,
                    port,
                    secret: password,
                    transport,
                    security: Security::Tls,
                    sni: yaml_str(map, "sni").or_else(|| yaml_str(map, "servername")),
                    alpn,
                    fingerprint,
                    flow: None,
                    reality_public_key,
                    reality_short_id,
                    xhttp: None,
                    udp,
                    fragment: None,
                    cipher: None,
                    alter_id: None,
                    ws_path,
                    ws_host,
                    grpc_service,
                    skip_cert_verify,
                }
            }
            "ss" | "shadowsocks" => {
                let Some(password) = yaml_str(map, "password") else {
                    continue;
                };
                let Some(cipher) = yaml_str(map, "cipher") else {
                    continue;
                };
                Server {
                    id: String::new(),
                    display_name,
                    protocol: Protocol::Shadowsocks,
                    host,
                    port,
                    secret: password,
                    transport: Transport::Tcp,
                    security: Security::None,
                    sni: None,
                    alpn: vec![],
                    fingerprint: None,
                    flow: None,
                    reality_public_key: None,
                    reality_short_id: None,
                    xhttp: None,
                    udp,
                    fragment: None,
                    cipher: Some(cipher),
                    alter_id: None,
                    ws_path: None,
                    ws_host: None,
                    grpc_service: None,
                    skip_cert_verify: false,
                }
            }
            "vmess" => {
                let Some(uuid) = yaml_str(map, "uuid") else {
                    continue;
                };
                let cipher = yaml_str(map, "cipher").unwrap_or_else(|| "auto".into());
                let alter_id = yaml_u16(map, "alterId").unwrap_or(0);
                let security = if yaml_bool(map, "tls").unwrap_or(false) {
                    Security::Tls
                } else {
                    Security::None
                };
                Server {
                    id: String::new(),
                    display_name,
                    protocol: Protocol::Vmess,
                    host,
                    port,
                    secret: uuid,
                    transport,
                    security,
                    sni: yaml_str(map, "servername").or_else(|| yaml_str(map, "sni")),
                    alpn,
                    fingerprint,
                    flow: None,
                    reality_public_key: None,
                    reality_short_id: None,
                    xhttp: None,
                    udp,
                    fragment: None,
                    cipher: Some(cipher),
                    alter_id: Some(alter_id),
                    ws_path,
                    ws_host,
                    grpc_service,
                    skip_cert_verify,
                }
            }
            _ => continue,
        };
        if !server.is_placeholder() {
            servers.push(server);
        }
    }
    Ok(servers)
}

/// Stable internal names. The daemon reconciles these by `(host, port,
/// display_name)` on refresh so the user's selection survives.
pub fn assign_server_ids(servers: &mut [Server]) {
    use std::collections::HashSet;
    use uuid::Uuid;

    let mut seen = HashSet::new();
    for server in servers.iter_mut() {
        let key = format!(
            "{}|{}|{}|{}",
            server.protocol, server.host, server.port, server.display_name
        );
        let mut id = format!(
            "srv-{}",
            &Uuid::new_v5(&Uuid::NAMESPACE_URL, key.as_bytes())
                .simple()
                .to_string()[..8]
        );
        if !seen.insert(id.clone()) {
            let mut n = 2;
            loop {
                let candidate = format!("{id}-{n}");
                if seen.insert(candidate.clone()) {
                    id = candidate;
                    break;
                }
                n += 1;
            }
        }
        server.id = id;
    }
}

pub fn parse_userinfo(raw: &str) -> UserInfo {
    let mut info = UserInfo::default();
    for part in raw.split(';') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let Ok(value) = value.trim().parse::<u64>() else {
            continue;
        };
        match key.trim() {
            "upload" => info.upload = value,
            "download" => info.download = value,
            "total" => info.total = value,
            "expire" => info.expire = value,
            _ => {}
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;

    fn b64(raw: &str) -> String {
        STANDARD.encode(raw)
    }

    #[test]
    fn parses_two_servers() {
        let raw = "\
vless://11111111-2222-3333-4444-555555555555@example.com:443?type=tcp&security=tls&sni=example.com#Node%20A
hysteria2://secret@example.org:443?sni=example.org#Node%20B
";
        let sub = parse_body(&b64(raw), Some("upload=1; download=2; total=3; expire=4")).unwrap();
        assert_eq!(sub.servers.len(), 2);
        assert!(sub.servers[0].id.starts_with("srv-"));
        assert!(sub.servers[1].id.starts_with("srv-"));
        assert_ne!(sub.servers[0].id, sub.servers[1].id);
        assert_eq!(sub.userinfo.download, 2);
        assert_eq!(sub.userinfo.expire, 4);
    }

    #[test]
    fn parses_clash_yaml_all_protocols() {
        let yaml = r#"
proxies:
  - name: "DE VLESS"
    type: vless
    server: de.example.com
    port: 443
    uuid: 11111111-2222-3333-4444-555555555555
    tls: true
    network: tcp
    reality-opts:
      public-key: pubkey123
      short-id: 01ab
  - name: "FI HY2"
    type: hysteria2
    server: fi.example.com
    port: 443
    password: secret
    sni: fi.example.com
  - name: "NL Trojan"
    type: trojan
    server: nl.example.com
    port: 443
    password: pw
    sni: nl.example.com
    network: ws
    ws-opts:
      path: /ws
      headers:
        Host: cdn.example.com
  - name: "SE SS"
    type: ss
    server: se.example.com
    port: 8388
    cipher: aes-256-gcm
    password: sspw
  - name: "US VMess"
    type: vmess
    server: us.example.com
    port: 443
    uuid: 22222222-3333-4444-5555-666666666666
    alterId: 0
    cipher: auto
    tls: true
"#;
        let sub = parse_body(yaml, None).unwrap();
        assert_eq!(sub.servers.len(), 5);
        assert_eq!(sub.servers[0].protocol, Protocol::Vless);
        assert_eq!(sub.servers[0].security, Security::Reality);
        assert_eq!(sub.servers[1].protocol, Protocol::Hysteria2);
        assert_eq!(sub.servers[2].protocol, Protocol::Trojan);
        assert_eq!(sub.servers[2].ws_path.as_deref(), Some("/ws"));
        assert_eq!(sub.servers[2].ws_host.as_deref(), Some("cdn.example.com"));
        assert_eq!(sub.servers[3].protocol, Protocol::Shadowsocks);
        assert_eq!(sub.servers[3].cipher.as_deref(), Some("aes-256-gcm"));
        assert_eq!(sub.servers[4].protocol, Protocol::Vmess);
    }

    #[test]
    fn parses_input_url_vs_inline() {
        match parse_input("https://sub.example.com/abc").unwrap() {
            SubscriptionInput::Url(u) => assert_eq!(u, "https://sub.example.com/abc"),
            _ => panic!("expected url"),
        }
        match parse_input("vless://uuid@example.com:443?type=tcp&security=tls#Solo").unwrap() {
            SubscriptionInput::Inline(sub) => assert_eq!(sub.servers.len(), 1),
            _ => panic!("expected inline"),
        }
    }

    #[test]
    fn builds_profile_headers() {
        let incy = SubscriptionHeaders::for_profile(SubscriptionProfile::Incy, "h1".into(), None);
        assert_eq!(incy.user_agent, "Incy/3.2.2");
        assert_eq!(incy.hwid, "h1");

        let happ = SubscriptionHeaders::for_profile(SubscriptionProfile::Happ, "h2".into(), None);
        assert_eq!(happ.user_agent, "Happ/3.0.0");
        assert_eq!(happ.hwid, "h2");

        let custom = SubscriptionHeaders::for_profile(
            SubscriptionProfile::Custom,
            "h3".into(),
            Some("MyClient/1.2"),
        );
        assert_eq!(custom.user_agent, "MyClient/1.2");
        assert_eq!(custom.app_version, "1.2");
    }

    #[test]
    fn detects_device_limit() {
        let raw = "vless://uuid@virtual:22500?type=tcp#Достигнут лимит устройств\n";
        let err = parse_body(&b64(raw), None).unwrap_err();
        assert!(matches!(err, SubscriptionError::DeviceLimit(_)));
    }

    #[test]
    fn server_ids_are_stable() {
        let raw = "vless://uuid@example.com:443?type=tcp&security=tls#Node\n";
        let a = parse_body(raw, None).unwrap();
        let b = parse_body(raw, None).unwrap();
        assert_eq!(a.servers[0].id, b.servers[0].id);
    }

    #[test]
    fn parses_plain_body() {
        let raw = "vless://uuid@example.com:443?type=tcp&security=tls#Node\n";
        let sub = parse_body(raw, None).unwrap();
        assert_eq!(sub.servers.len(), 1);
    }

    #[test]
    fn parses_userinfo() {
        let info = parse_userinfo("upload=10; download=20; total=0; expire=1800262408");
        assert_eq!(info.upload, 10);
        assert_eq!(info.download, 20);
        assert_eq!(info.total, 0);
        assert_eq!(info.expire, 1800262408);
    }
}

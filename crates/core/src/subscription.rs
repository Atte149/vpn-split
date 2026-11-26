use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::Server;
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

impl Default for SubscriptionHeaders {
    fn default() -> Self {
        Self {
            user_agent: "Incy/3.2.2".into(),
            hwid: String::new(),
            device_os: "linux".into(),
            ver_os: "Fedora 44".into(),
            device_model: "pc".into(),
            app_version: "3.2.2".into(),
        }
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
    #[error("subscription body is not valid base64/URI list")]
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
    let response = request.call().map_err(|e| SubscriptionError::Http(e.to_string()))?;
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
    let text = if body.contains("://") {
        body.to_string()
    } else {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(body.trim())
            .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(body.trim()))
            .map_err(|_| SubscriptionError::Decode)?;
        String::from_utf8(decoded).map_err(|_| SubscriptionError::Decode)?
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
            return Err(SubscriptionError::DeviceLimit(text.lines().next().unwrap_or("").into()));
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

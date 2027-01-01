use std::time::Duration;

use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Minimal blocking client for mihomo's REST API.
///
/// The daemon uses this for rule/provider hot updates, health checks and
/// connection/event inspection. It is intentionally blocking; call it from a
/// `spawn_blocking` task in async code.
#[derive(Debug, Clone)]
pub struct MihomoApi {
    base: String,
    secret: String,
    agent: ureq::Agent,
}

impl MihomoApi {
    pub fn new(base: impl Into<String>, secret: impl Into<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(3))
            .timeout_read(Duration::from_secs(5))
            .build();
        Self {
            base: base.into(),
            secret: secret.into(),
            agent,
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base.trim_end_matches('/'), path)
    }

    fn get(&self, path: &str) -> Result<Value, ApiError> {
        let request = self
            .agent
            .get(&self.url(path))
            .set("Authorization", &format!("Bearer {}", self.secret));
        let response = request.call().map_err(|e| ApiError::Http(e.to_string()))?;
        let body = response
            .into_string()
            .map_err(|e| ApiError::Http(e.to_string()))?;
        Ok(serde_json::from_str(&body)?)
    }

    fn put(&self, path: &str) -> Result<(), ApiError> {
        let request = self
            .agent
            .request("PUT", &self.url(path))
            .set("Authorization", &format!("Bearer {}", self.secret));
        request.call().map_err(|e| ApiError::Http(e.to_string()))?;
        Ok(())
    }

    pub fn version(&self) -> Result<Value, ApiError> {
        self.get("/version")
    }

    pub fn rules(&self) -> Result<Value, ApiError> {
        self.get("/rules")
    }

    pub fn connections(&self) -> Result<Value, ApiError> {
        self.get("/connections")
    }

    pub fn proxies(&self) -> Result<Value, ApiError> {
        self.get("/proxies")
    }

    pub fn configs(&self) -> Result<Value, ApiError> {
        self.get("/configs")
    }

    pub fn providers_rules(&self) -> Result<Value, ApiError> {
        self.get("/providers/rules")
    }

    pub fn providers_proxies(&self) -> Result<Value, ApiError> {
        self.get("/providers/proxies")
    }

    pub fn provider_proxies(&self, name: &str) -> Result<Value, ApiError> {
        self.get(&format!("/providers/proxies/{name}"))
    }

    pub fn update_rule_provider(&self, name: &str) -> Result<(), ApiError> {
        self.put(&format!("/providers/rules/{name}"))
    }

    pub fn update_proxy_provider(&self, name: &str) -> Result<(), ApiError> {
        self.put(&format!("/providers/proxies/{name}"))
    }

    /// Close all active connections so rule/app changes take effect immediately.
    pub fn close_all_connections(&self) -> Result<(), ApiError> {
        let request = self
            .agent
            .request("DELETE", &self.url("/connections"))
            .set("Authorization", &format!("Bearer {}", self.secret));
        request.call().map_err(|e| ApiError::Http(e.to_string()))?;
        Ok(())
    }

    /// Close a single active connection by ID (e.g. a stalled DPI connection).
    pub fn close_connection(&self, id: &str) -> Result<(), ApiError> {
        let request = self
            .agent
            .request("DELETE", &self.url(&format!("/connections/{id}")))
            .set("Authorization", &format!("Bearer {}", self.secret));
        request.call().map_err(|e| ApiError::Http(e.to_string()))?;
        Ok(())
    }

    /// Reload mihomo from the given config path (`PUT /configs?force=true`).
    pub fn reload_config(&self, config_path: &std::path::Path) -> Result<(), ApiError> {
        let body = serde_json::json!({ "path": config_path.display().to_string() }).to_string();
        let request = self
            .agent
            .request("PUT", &self.url("/configs?force=true"))
            .set("Authorization", &format!("Bearer {}", self.secret))
            .set("Content-Type", "application/json");
        request
            .send_string(&body)
            .map_err(|e| ApiError::Http(e.to_string()))?;
        Ok(())
    }

    /// Switch the whole core between `rule` and `direct` without stopping
    /// TUN. Used by the UI connect/disconnect toggle.
    pub fn set_mode(&self, mode: &str) -> Result<(), ApiError> {
        let body = serde_json::json!({ "mode": mode }).to_string();
        let request = self
            .agent
            .request("PATCH", &self.url("/configs"))
            .set("Authorization", &format!("Bearer {}", self.secret))
            .set("Content-Type", "application/json");
        request
            .send_string(&body)
            .map_err(|e| ApiError::Http(e.to_string()))?;
        Ok(())
    }

    pub fn select_proxy(&self, group: &str, proxy: &str) -> Result<(), ApiError> {
        let body = serde_json::json!({ "name": proxy }).to_string();
        let request = self
            .agent
            .request("PUT", &self.url(&format!("/proxies/{group}")))
            .set("Authorization", &format!("Bearer {}", self.secret))
            .set("Content-Type", "application/json");
        request
            .send_string(&body)
            .map_err(|e| ApiError::Http(e.to_string()))?;
        Ok(())
    }

    /// Force a URL test on an `url-test` group. This is what makes a
    /// subscription refresh switch immediately instead of waiting for the
    /// next interval.
    pub fn force_health_check(&self, group: &str) -> Result<Value, ApiError> {
        self.get(&format!(
            "/group/{group}/delay?url=https%3A%2F%2Fwww.gstatic.com%2Fgenerate_204&timeout=5000"
        ))
    }

    pub fn dns_query(&self, name: &str, kind: &str) -> Result<Value, ApiError> {
        self.get(&format!("/dns/query?name={name}&type={kind}"))
    }

    /// Resolve a hostname through mihomo's own DNS (respecting the configured
    /// direct/proxy nameserver policy). Used by the learning probes.
    pub fn dns_lookup(&self, name: &str) -> Result<Vec<std::net::IpAddr>, ApiError> {
        let mut out = Vec::new();
        for kind in ["A", "AAAA"] {
            let value = self.dns_query(name, kind)?;
            if let Some(answers) = value.get("Answer").and_then(Value::as_array) {
                for answer in answers {
                    if let Some(data) = answer.get("data").and_then(Value::as_str) {
                        if let Ok(ip) = data.parse() {
                            out.push(ip);
                        }
                    }
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    pub fn wait_ready(&self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if self.version().is_ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        false
    }
}

/// A `ureq` resolver backed by mihomo's DNS API. Used after mihomo is up, so
/// subscription refresh does not depend on a possibly poisoned system DNS.
#[derive(Clone)]
pub struct MihomoDnsResolver {
    api: MihomoApi,
}

impl MihomoDnsResolver {
    pub fn new(api: MihomoApi) -> Self {
        Self { api }
    }
}

impl ureq::Resolver for MihomoDnsResolver {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
        let (host, port) = split_netloc(netloc).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid netloc")
        })?;
        let ips = self
            .api
            .dns_lookup(&host)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        let addresses = ips
            .into_iter()
            .map(|ip| std::net::SocketAddr::new(ip, port))
            .collect::<Vec<_>>();
        if addresses.is_empty() {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("mihomo DNS returned no address for {host}"),
            ))
        } else {
            Ok(addresses)
        }
    }
}

fn split_netloc(netloc: &str) -> Option<(String, u16)> {
    if let Some(rest) = netloc.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        let port = rest.strip_prefix(':')?.parse().ok()?;
        return Some((host.to_string(), port));
    }
    let (host, port) = netloc.rsplit_once(':')?;
    Some((host.to_string(), port.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_urls() {
        let api = MihomoApi::new("http://127.0.0.1:9090", "secret");
        assert_eq!(api.base(), "http://127.0.0.1:9090");
    }
}

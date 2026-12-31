use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    Timeout,
    Refused,
    Reset,
    Tls,
    Dns,
    ProxyHop,
    Other,
}

/// One subscription server endpoint. Used to distinguish a proxy-hop failure
/// (`de.example.net:443: connect: i/o timeout`) from a destination failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEndpoint {
    pub host: String,
    pub port: u16,
}

impl ServerEndpoint {
    pub fn new(host: impl AsRef<str>, port: u16) -> Self {
        Self {
            host: host.as_ref().trim().to_ascii_lowercase(),
            port,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionEvent {
    pub timestamp: i64,
    pub network: String,
    pub destination: String,
    pub process: String,
    pub uid: u32,
    pub outbound: String,
    pub rule: String,
    pub outcome: Outcome,
    pub error: Option<String>,
    pub error_class: Option<ErrorClass>,
}

static FAILURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\[(?P<net>TCP|UDP)\] dial (?P<outbound>\S+) \(match (?P<rule>.+?)\) (?P<src>\S+)\((?P<proc>[^,]+), uid=(?P<uid>\d+)\) --> (?P<dest>\S+) error: (?P<err>.*)$",
    )
    .expect("failure regex")
});

static SUCCESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\[(?P<net>TCP|UDP)\] (?P<src>\S+)\((?P<proc>[^,]+), uid=(?P<uid>\d+)\) --> (?P<dest>\S+) match (?P<rule>.+?) using (?P<outbound>.+)$",
    )
    .expect("success regex")
});

/// mihomo writes `time="..." level=info msg="[TCP] ..."` to stdout. The API
/// `/logs` payload is the inner message only. This helper accepts both.
pub fn extract_message(line: &str) -> String {
    if let Some(start) = line.find("msg=\"") {
        let rest = &line[start + 5..];
        if let Some(end) = rest.rfind('"') {
            return rest[..end]
                .replace("\\\"", "\"")
                .replace("\\u003e", ">")
                .replace("\\u003c", "<")
                .replace("\\u0026", "&");
        }
    }
    line.to_string()
}

pub fn parse_line(line: &str) -> Option<ConnectionEvent> {
    let message = extract_message(line);
    if let Some(caps) = FAILURE.captures(&message) {
        let error = caps.name("err").map(|m| m.as_str().to_string());
        return Some(ConnectionEvent {
            timestamp: 0,
            network: caps.name("net")?.as_str().to_string(),
            destination: caps.name("dest")?.as_str().to_string(),
            process: caps.name("proc")?.as_str().trim().to_string(),
            uid: caps.name("uid")?.as_str().parse().ok()?,
            outbound: caps.name("outbound")?.as_str().to_string(),
            rule: caps.name("rule")?.as_str().to_string(),
            outcome: Outcome::Failure,
            error_class: error.as_deref().map(|err| classify_error(err, &[])),
            error,
        });
    }
    if let Some(caps) = SUCCESS.captures(&message) {
        return Some(ConnectionEvent {
            timestamp: 0,
            network: caps.name("net")?.as_str().to_string(),
            destination: caps.name("dest")?.as_str().to_string(),
            process: caps.name("proc")?.as_str().trim().to_string(),
            uid: caps.name("uid")?.as_str().parse().ok()?,
            outbound: caps.name("outbound")?.as_str().trim().to_string(),
            rule: caps.name("rule")?.as_str().to_string(),
            outcome: Outcome::Success,
            error: None,
            error_class: None,
        });
    }
    None
}

/// Classify a mihomo dial error. `endpoints` are the subscription server
/// hosts/ports; if the error mentions one of them, this is a proxy-hop failure
/// rather than a destination failure.
pub fn classify_error(error: &str, endpoints: &[ServerEndpoint]) -> ErrorClass {
    let lower = error.to_ascii_lowercase();
    for endpoint in endpoints {
        let host = endpoint.host.trim();
        if host.len() >= 4 && lower.contains(host) {
            return ErrorClass::ProxyHop;
        }
        let with_port = format!("{host}:{}", endpoint.port);
        if lower.contains(&with_port) {
            return ErrorClass::ProxyHop;
        }
    }
    if lower.contains("timeout") || lower.contains("i/o timeout") || lower.contains("deadline") {
        ErrorClass::Timeout
    } else if lower.contains("connection refused") || lower.contains("connect: connection refused")
    {
        ErrorClass::Refused
    } else if lower.contains("reset by peer") || lower.contains("eof") {
        ErrorClass::Reset
    } else if lower.contains("tls") || lower.contains("certificate") || lower.contains("handshake")
    {
        ErrorClass::Tls
    } else if lower.contains("no such host")
        || lower.contains("dns")
        || lower.contains("name resolution")
    {
        ErrorClass::Dns
    } else {
        ErrorClass::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAIL: &str = r#"[TCP] dial dead (match Domain/example.com) 127.0.0.1:38120(curl, uid=1000) --> example.com:443 error: 127.0.0.1:1 connect error: dial tcp 127.0.0.1:1: connect: connection refused"#;
    const OK: &str =
        r#"[TCP] 127.0.0.1:57424(curl, uid=1000) --> ifconfig.me:443 match Match using srv-01"#;
    const WRAPPED: &str = r#"time="2026-11-09T22:35:12+03:00" level=info msg="[TCP] 127.0.0.1:57424(curl, uid=1000) --> ifconfig.me:443 match Match using srv-01""#;

    #[test]
    fn parses_failure() {
        let event = parse_line(FAIL).unwrap();
        assert_eq!(event.outcome, Outcome::Failure);
        assert_eq!(event.destination, "example.com:443");
        assert_eq!(event.process, "curl");
        assert_eq!(event.outbound, "dead");
        assert_eq!(event.rule, "Domain/example.com");
        assert_eq!(event.error_class, Some(ErrorClass::Refused));
    }

    #[test]
    fn parses_success() {
        let event = parse_line(OK).unwrap();
        assert_eq!(event.outcome, Outcome::Success);
        assert_eq!(event.rule, "Match");
        assert_eq!(event.outbound, "srv-01");
    }

    #[test]
    fn parses_wrapped() {
        let event = parse_line(WRAPPED).unwrap();
        assert_eq!(event.destination, "ifconfig.me:443");
    }

    #[test]
    fn classifies_proxy_hop() {
        let endpoints = vec![ServerEndpoint::new("de.grizzlyvpn.biz", 443)];
        let err = "de.grizzlyvpn.biz:443 connect error: dial tcp 77.239.123.47:443: i/o timeout";
        assert_eq!(classify_error(err, &endpoints), ErrorClass::ProxyHop);
        assert_eq!(
            classify_error("example.com:443 timeout", &endpoints),
            ErrorClass::Timeout
        );
    }
}

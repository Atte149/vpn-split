use std::collections::BTreeMap;

use serde_json::Value;
use thiserror::Error;
use url::Url;

use crate::model::{Protocol, Security, Server, Transport, XhttpOptions};

#[derive(Debug, Error)]
pub enum UriError {
    #[error("unsupported scheme: {0}")]
    UnsupportedScheme(String),
    #[error("missing host")]
    MissingHost,
    #[error("missing secret (uuid/password)")]
    MissingSecret,
    #[error("invalid URL: {0}")]
    InvalidUrl(#[from] url::ParseError),
    #[error("placeholder server")]
    Placeholder,
}

fn decode(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .into_owned()
}

fn query_map(url: &Url) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in url.query_pairs() {
        out.insert(k.into_owned(), v.into_owned());
    }
    out
}

fn alpn(params: &BTreeMap<String, String>) -> Vec<String> {
    params
        .get("alpn")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_extra(params: &BTreeMap<String, String>) -> BTreeMap<String, Value> {
    let Some(raw) = params.get("extra") else {
        return BTreeMap::new();
    };
    let decoded = decode(raw);
    serde_json::from_str::<Value>(&decoded)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .map(|obj| obj.into_iter().collect())
        .unwrap_or_default()
}

/// Parse a single `vless://` / `hysteria2://` URI.
///
/// Unsupported schemes return `UnsupportedScheme`; the subscription parser
/// skips them rather than failing the whole list.
pub fn parse_uri(uri: &str) -> Result<Server, UriError> {
    let uri = uri.trim();
    let url = Url::parse(uri)?;
    let scheme = url.scheme().to_ascii_lowercase();
    let params = query_map(&url);

    let display_name = {
        let raw = url.fragment().unwrap_or("");
        let name = decode(raw).trim().to_string();
        if name.is_empty() {
            format!(
                "{}:{}",
                url.host_str().unwrap_or("?"),
                url.port().unwrap_or(443)
            )
        } else {
            name
        }
    };

    let host = url.host_str().unwrap_or("").to_string();
    if host.is_empty() {
        return Err(UriError::MissingHost);
    }
    let port = url.port().unwrap_or(443);

    match scheme.as_str() {
        "vless" => {
            let uuid = decode(url.username());
            if uuid.is_empty() {
                return Err(UriError::MissingSecret);
            }
            let security = Security::from_uri(params.get("security").map(String::as_str).unwrap_or("tls"));
            let transport = Transport::from_uri(params.get("type").map(String::as_str).unwrap_or("tcp"));
            let xhttp = (transport == Transport::Xhttp).then(|| XhttpOptions {
                path: params.get("path").cloned(),
                host: params.get("host").cloned(),
                mode: params.get("mode").cloned(),
                extra: parse_extra(&params),
            });
            let server = Server {
                id: String::new(),
                display_name,
                protocol: Protocol::Vless,
                host,
                port,
                secret: uuid,
                transport,
                security,
                sni: params.get("sni").cloned(),
                alpn: alpn(&params),
                fingerprint: params.get("fp").cloned(),
                flow: params.get("flow").cloned().filter(|v| !v.is_empty()),
                reality_public_key: params.get("pbk").cloned(),
                reality_short_id: params.get("sid").cloned(),
                xhttp,
                udp: true,
                fragment: params
                    .get("fm")
                    .and_then(|raw| serde_json::from_str::<Value>(&decode(raw)).ok()),
            };
            if server.is_placeholder() {
                return Err(UriError::Placeholder);
            }
            Ok(server)
        }
        "hysteria2" | "hy2" => {
            let mut secret = decode(url.username());
            if let Some(password) = url.password() {
                let password = decode(password);
                if secret.is_empty() {
                    secret = password;
                } else {
                    secret = format!("{secret}:{password}");
                }
            }
            if secret.is_empty() {
                return Err(UriError::MissingSecret);
            }
            let server = Server {
                id: String::new(),
                display_name,
                protocol: Protocol::Hysteria2,
                host,
                port,
                secret,
                transport: Transport::Tcp,
                security: Security::Tls,
                sni: params.get("sni").cloned(),
                alpn: alpn(&params),
                fingerprint: params.get("fp").cloned(),
                flow: None,
                reality_public_key: None,
                reality_short_id: None,
                xhttp: None,
                udp: true,
                fragment: params
                    .get("fm")
                    .and_then(|raw| serde_json::from_str::<Value>(&decode(raw)).ok()),
            };
            if server.is_placeholder() {
                return Err(UriError::Placeholder);
            }
            Ok(server)
        }
        other => Err(UriError::UnsupportedScheme(other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VLESS: &str = "vless://11111111-2222-3333-4444-555555555555@example.com:443?type=tcp&security=reality&sni=cdn.example.com&fp=chrome&pbk=abcdef&sid=0123&flow=xtls-rprx-vision#%20Test%20Node";

    #[test]
    fn parses_vless_reality() {
        let server = parse_uri(VLESS).unwrap();
        assert_eq!(server.protocol, Protocol::Vless);
        assert_eq!(server.host, "example.com");
        assert_eq!(server.display_name, "Test Node");
        assert_eq!(server.security, Security::Reality);
        assert_eq!(server.flow.as_deref(), Some("xtls-rprx-vision"));
        assert_eq!(server.reality_public_key.as_deref(), Some("abcdef"));
        assert_eq!(server.alpn, Vec::<String>::new());
    }

    #[test]
    fn parses_hysteria2() {
        let uri = "hysteria2://secret@example.com:443?sni=example.com#Finland";
        let server = parse_uri(uri).unwrap();
        assert_eq!(server.protocol, Protocol::Hysteria2);
        assert_eq!(server.secret, "secret");
        assert_eq!(server.sni.as_deref(), Some("example.com"));
    }

    #[test]
    fn skips_placeholder() {
        let uri = "vless://uuid@virtual:22500?type=xhttp&security=reality#Auto";
        assert!(matches!(parse_uri(uri), Err(UriError::Placeholder)));
    }

    #[test]
    fn parses_xhttp_extra() {
        let extra = r#"{"xPaddingKey":"_dc","uplinkHTTPMethod":"GET"}"#;
        let uri = format!(
            "vless://uuid@example.com:443?type=xhttp&security=tls&path=%2Fupload&host=example.com&mode=packet-up&extra={}#Node"
        , urlencoding(extra));
        let server = parse_uri(&uri).unwrap();
        let xhttp = server.xhttp.unwrap();
        assert_eq!(xhttp.path.as_deref(), Some("/upload"));
        assert_eq!(xhttp.mode.as_deref(), Some("packet-up"));
        assert_eq!(xhttp.extra.get("xPaddingKey").unwrap(), "_dc");
    }

    fn urlencoding(raw: &str) -> String {
        raw.replace('{', "%7B")
            .replace('}', "%7D")
            .replace('"', "%22")
            .replace(':', "%3A")
            .replace(',', "%2C")
    }
}

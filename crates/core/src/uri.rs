use std::collections::BTreeMap;

use base64::Engine as _;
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
    #[error("invalid encoding: {0}")]
    InvalidEncoding(String),
    #[error("placeholder server")]
    Placeholder,
}

fn decode(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .into_owned()
}

fn decode_base64_lossy(raw: &str) -> Result<String, UriError> {
    let cleaned = raw.trim().replace(['\r', '\n', ' '], "");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&cleaned)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&cleaned))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(&cleaned))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&cleaned))
        .map_err(|e| UriError::InvalidEncoding(e.to_string()))?;
    String::from_utf8(decoded).map_err(|e| UriError::InvalidEncoding(e.to_string()))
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

fn parse_bool_param(params: &BTreeMap<String, String>, keys: &[&str]) -> bool {
    for key in keys {
        if let Some(value) = params.get(*key) {
            let v = value.trim().to_ascii_lowercase();
            if v == "1" || v == "true" || v == "yes" {
                return true;
            }
        }
    }
    false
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

fn transport_fields(
    transport: Transport,
    params: &BTreeMap<String, String>,
) -> (Option<String>, Option<String>, Option<String>) {
    let path = params.get("path").cloned().filter(|v| !v.is_empty());
    let host = params.get("host").cloned().filter(|v| !v.is_empty());
    let grpc = params
        .get("serviceName")
        .or_else(|| params.get("service-name"))
        .cloned()
        .filter(|v| !v.is_empty());
    match transport {
        Transport::Ws | Transport::HttpUpgrade => (path, host, None),
        Transport::Grpc => (None, None, grpc),
        _ => (None, None, None),
    }
}

/// Parse a single `vless://`, `hysteria2://`, `hy2://`, `trojan://`, `ss://`, or `vmess://` URI.
///
/// Unsupported schemes return `UnsupportedScheme`; the subscription parser
/// skips them rather than failing the whole list.
pub fn parse_uri(uri: &str) -> Result<Server, UriError> {
    let uri = uri.trim();
    if let Some(rest) = uri
        .strip_prefix("vmess://")
        .or_else(|| uri.strip_prefix("VMESS://"))
    {
        return parse_vmess(rest);
    }
    if let Some(rest) = uri
        .strip_prefix("ss://")
        .or_else(|| uri.strip_prefix("SS://"))
    {
        return parse_shadowsocks(rest);
    }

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
            let security =
                Security::from_uri(params.get("security").map(String::as_str).unwrap_or("tls"));
            let transport =
                Transport::from_uri(params.get("type").map(String::as_str).unwrap_or("tcp"));
            let xhttp = (transport == Transport::Xhttp).then(|| XhttpOptions {
                path: params.get("path").cloned(),
                host: params.get("host").cloned(),
                mode: params.get("mode").cloned(),
                extra: parse_extra(&params),
            });
            let (ws_path, ws_host, grpc_service) = transport_fields(transport, &params);
            let server = Server {
                id: String::new(),
                display_name,
                protocol: Protocol::Vless,
                host,
                port,
                secret: uuid,
                transport,
                security,
                sni: params.get("sni").cloned().filter(|v| !v.is_empty()),
                alpn: alpn(&params),
                fingerprint: params.get("fp").cloned().filter(|v| !v.is_empty()),
                flow: params.get("flow").cloned().filter(|v| !v.is_empty()),
                reality_public_key: params.get("pbk").cloned().filter(|v| !v.is_empty()),
                reality_short_id: params.get("sid").cloned().filter(|v| !v.is_empty()),
                xhttp,
                udp: true,
                fragment: params
                    .get("fm")
                    .and_then(|raw| serde_json::from_str::<Value>(&decode(raw)).ok()),
                cipher: None,
                alter_id: None,
                ws_path,
                ws_host,
                grpc_service,
                skip_cert_verify: parse_bool_param(&params, &["allowInsecure", "insecure"]),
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
                sni: params.get("sni").cloned().filter(|v| !v.is_empty()),
                alpn: alpn(&params),
                fingerprint: params.get("fp").cloned().filter(|v| !v.is_empty()),
                flow: None,
                reality_public_key: None,
                reality_short_id: None,
                xhttp: None,
                udp: true,
                fragment: params
                    .get("fm")
                    .and_then(|raw| serde_json::from_str::<Value>(&decode(raw)).ok()),
                cipher: None,
                alter_id: None,
                ws_path: None,
                ws_host: None,
                grpc_service: None,
                skip_cert_verify: parse_bool_param(&params, &["insecure", "allowInsecure"]),
            };
            if server.is_placeholder() {
                return Err(UriError::Placeholder);
            }
            Ok(server)
        }
        "trojan" => {
            let mut password = decode(url.username());
            if let Some(pw) = url.password() {
                let pw = decode(pw);
                password = if password.is_empty() {
                    pw
                } else {
                    format!("{password}:{pw}")
                };
            }
            if password.is_empty() {
                return Err(UriError::MissingSecret);
            }
            let transport =
                Transport::from_uri(params.get("type").map(String::as_str).unwrap_or("tcp"));
            let security = params
                .get("security")
                .map(|s| Security::from_uri(s))
                .unwrap_or(Security::Tls);
            let (ws_path, ws_host, grpc_service) = transport_fields(transport, &params);
            let server = Server {
                id: String::new(),
                display_name,
                protocol: Protocol::Trojan,
                host,
                port,
                secret: password,
                transport,
                security,
                sni: params
                    .get("sni")
                    .or_else(|| params.get("peer"))
                    .cloned()
                    .filter(|v| !v.is_empty()),
                alpn: alpn(&params),
                fingerprint: params.get("fp").cloned().filter(|v| !v.is_empty()),
                flow: None,
                reality_public_key: params.get("pbk").cloned().filter(|v| !v.is_empty()),
                reality_short_id: params.get("sid").cloned().filter(|v| !v.is_empty()),
                xhttp: None,
                udp: true,
                fragment: None,
                cipher: None,
                alter_id: None,
                ws_path,
                ws_host,
                grpc_service,
                skip_cert_verify: parse_bool_param(&params, &["allowInsecure", "insecure"]),
            };
            if server.is_placeholder() {
                return Err(UriError::Placeholder);
            }
            Ok(server)
        }
        other => Err(UriError::UnsupportedScheme(other.to_string())),
    }
}

fn parse_shadowsocks(rest: &str) -> Result<Server, UriError> {
    let (without_frag, frag) = match rest.split_once('#') {
        Some((a, b)) => (a, Some(decode(b).trim().to_string())),
        None => (rest, None),
    };
    let (main, _query) = match without_frag.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (without_frag, None),
    };

    let (cipher, password, host, port) = if let Some((userinfo, hostport)) = main.rsplit_once('@') {
        // SIP002: base64(method:password)@host:port (or plain percent-encoded method:password)
        let decoded_userinfo = if userinfo.contains(':') {
            decode(userinfo)
        } else {
            decode_base64_lossy(userinfo)?
        };
        let (cipher, password) = decoded_userinfo
            .split_once(':')
            .ok_or(UriError::MissingSecret)?;
        let (host, port) = parse_host_port(hostport)?;
        (cipher.to_string(), password.to_string(), host, port)
    } else {
        // Legacy: base64(method:password@host:port)
        let decoded = decode_base64_lossy(main)?;
        let (userinfo, hostport) = decoded.rsplit_once('@').ok_or(UriError::MissingHost)?;
        let (cipher, password) = userinfo.split_once(':').ok_or(UriError::MissingSecret)?;
        let (host, port) = parse_host_port(hostport)?;
        (cipher.to_string(), password.to_string(), host, port)
    };

    if host.is_empty() {
        return Err(UriError::MissingHost);
    }
    if cipher.is_empty() || password.is_empty() {
        return Err(UriError::MissingSecret);
    }
    let display_name = frag
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{host}:{port}"));

    let server = Server {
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
        udp: true,
        fragment: None,
        cipher: Some(cipher),
        alter_id: None,
        ws_path: None,
        ws_host: None,
        grpc_service: None,
        skip_cert_verify: false,
    };
    if server.is_placeholder() {
        return Err(UriError::Placeholder);
    }
    Ok(server)
}

fn parse_host_port(raw: &str) -> Result<(String, u16), UriError> {
    let raw = raw.trim().trim_end_matches('/');
    if let Some(rest) = raw.strip_prefix('[') {
        let (host, port_part) = rest.split_once("]:").ok_or(UriError::MissingHost)?;
        let port = port_part
            .parse::<u16>()
            .map_err(|_| UriError::InvalidEncoding(format!("invalid port: {port_part}")))?;
        return Ok((host.to_string(), port));
    }
    let (host, port_str) = raw.rsplit_once(':').ok_or(UriError::MissingHost)?;
    let port = port_str
        .parse::<u16>()
        .map_err(|_| UriError::InvalidEncoding(format!("invalid port: {port_str}")))?;
    Ok((host.to_string(), port))
}

fn json_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key).and_then(|v| match v {
        Value::String(s) => {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn parse_vmess(rest: &str) -> Result<Server, UriError> {
    let decoded = decode_base64_lossy(rest)?;
    let value: Value =
        serde_json::from_str(&decoded).map_err(|e| UriError::InvalidEncoding(e.to_string()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| UriError::InvalidEncoding("vmess payload must be JSON object".into()))?;

    let host = json_str(obj, "add").ok_or(UriError::MissingHost)?;
    let port_str = json_str(obj, "port").unwrap_or_else(|| "443".into());
    let port = port_str
        .parse::<u16>()
        .map_err(|_| UriError::InvalidEncoding(format!("invalid port: {port_str}")))?;
    let uuid = json_str(obj, "id").ok_or(UriError::MissingSecret)?;
    let alter_id = json_str(obj, "aid")
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let cipher = json_str(obj, "scy")
        .or_else(|| json_str(obj, "cipher"))
        .unwrap_or_else(|| "auto".into());
    let net = json_str(obj, "net").unwrap_or_else(|| "tcp".into());
    let transport = Transport::from_uri(&net);
    let tls_raw = json_str(obj, "tls").unwrap_or_default();
    let security = if tls_raw.eq_ignore_ascii_case("tls") || tls_raw == "1" {
        Security::Tls
    } else if tls_raw.eq_ignore_ascii_case("reality") {
        Security::Reality
    } else {
        Security::None
    };
    let sni = json_str(obj, "sni").or_else(|| {
        if security != Security::None {
            json_str(obj, "host")
        } else {
            None
        }
    });
    let alpn = json_str(obj, "alpn")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let path = json_str(obj, "path");
    let v_host = json_str(obj, "host");
    let (ws_path, ws_host, grpc_service) = match transport {
        Transport::Ws | Transport::HttpUpgrade => (path, v_host, None),
        Transport::Grpc => (None, None, path),
        _ => (None, None, None),
    };
    let display_name = json_str(obj, "ps").unwrap_or_else(|| format!("{host}:{port}"));

    let server = Server {
        id: String::new(),
        display_name,
        protocol: Protocol::Vmess,
        host,
        port,
        secret: uuid,
        transport,
        security,
        sni,
        alpn,
        fingerprint: json_str(obj, "fp"),
        flow: None,
        reality_public_key: json_str(obj, "pbk"),
        reality_short_id: json_str(obj, "sid"),
        xhttp: None,
        udp: true,
        fragment: None,
        cipher: Some(cipher),
        alter_id: Some(alter_id),
        ws_path,
        ws_host,
        grpc_service,
        skip_cert_verify: false,
    };
    if server.is_placeholder() {
        return Err(UriError::Placeholder);
    }
    Ok(server)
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
    fn parses_vless_ws_and_grpc() {
        let ws = "vless://uuid@example.com:443?type=ws&security=tls&path=%2Fws&host=cdn.example.com&sni=cdn.example.com#WS";
        let s = parse_uri(ws).unwrap();
        assert_eq!(s.transport, Transport::Ws);
        assert_eq!(s.ws_path.as_deref(), Some("/ws"));
        assert_eq!(s.ws_host.as_deref(), Some("cdn.example.com"));

        let grpc = "vless://uuid@example.com:443?type=grpc&security=tls&serviceName=mygrpc#gRPC";
        let g = parse_uri(grpc).unwrap();
        assert_eq!(g.transport, Transport::Grpc);
        assert_eq!(g.grpc_service.as_deref(), Some("mygrpc"));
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
    fn parses_trojan() {
        let uri = "trojan://pass123@tr.example.com:443?sni=tr.example.com&type=ws&path=%2Ft&host=h.example.com&allowInsecure=1#Trojan%20EU";
        let server = parse_uri(uri).unwrap();
        assert_eq!(server.protocol, Protocol::Trojan);
        assert_eq!(server.secret, "pass123");
        assert_eq!(server.transport, Transport::Ws);
        assert_eq!(server.ws_path.as_deref(), Some("/t"));
        assert_eq!(server.ws_host.as_deref(), Some("h.example.com"));
        assert!(server.skip_cert_verify);
        assert_eq!(server.display_name, "Trojan EU");
    }

    #[test]
    fn parses_shadowsocks_sip002_and_legacy() {
        let creds =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("aes-256-gcm:my-secret");
        let sip002 = format!("ss://{creds}@ss.example.com:8388#SS%20One");
        let s1 = parse_uri(&sip002).unwrap();
        assert_eq!(s1.protocol, Protocol::Shadowsocks);
        assert_eq!(s1.cipher.as_deref(), Some("aes-256-gcm"));
        assert_eq!(s1.secret, "my-secret");
        assert_eq!(s1.port, 8388);
        assert_eq!(s1.display_name, "SS One");

        let legacy_payload = base64::engine::general_purpose::STANDARD
            .encode("chacha20-ietf-poly1305:pw2@legacy.example.com:9000");
        let legacy = format!("ss://{legacy_payload}#Legacy");
        let s2 = parse_uri(&legacy).unwrap();
        assert_eq!(s2.protocol, Protocol::Shadowsocks);
        assert_eq!(s2.cipher.as_deref(), Some("chacha20-ietf-poly1305"));
        assert_eq!(s2.secret, "pw2");
        assert_eq!(s2.host, "legacy.example.com");
        assert_eq!(s2.port, 9000);
    }

    #[test]
    fn parses_vmess() {
        let payload = serde_json::json!({
            "v": "2",
            "ps": "VMess Node",
            "add": "vm.example.com",
            "port": "443",
            "id": "11111111-2222-3333-4444-555555555555",
            "aid": "0",
            "scy": "auto",
            "net": "ws",
            "host": "cdn.example.com",
            "path": "/vmess",
            "tls": "tls",
            "sni": "cdn.example.com"
        });
        let encoded = base64::engine::general_purpose::STANDARD.encode(payload.to_string());
        let server = parse_uri(&format!("vmess://{encoded}")).unwrap();
        assert_eq!(server.protocol, Protocol::Vmess);
        assert_eq!(server.display_name, "VMess Node");
        assert_eq!(server.cipher.as_deref(), Some("auto"));
        assert_eq!(server.alter_id, Some(0));
        assert_eq!(server.transport, Transport::Ws);
        assert_eq!(server.security, Security::Tls);
        assert_eq!(server.ws_path.as_deref(), Some("/vmess"));
        assert_eq!(server.ws_host.as_deref(), Some("cdn.example.com"));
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
            "vless://uuid@example.com:443?type=xhttp&security=tls&path=%2Fupload&host=example.com&mode=packet-up&extra={}#Node",
            urlencoding(extra)
        );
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

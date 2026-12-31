use std::fs;
use std::io::Write;
use std::path::Path;

use serde::Serialize;
use thiserror::Error;

use crate::model::{AppRule, LearnedRule, Route, RuleKind};

pub const APPS_PROVIDER: &str = "apps";
pub const MANUAL_DIRECT_PROVIDER: &str = "manual-direct";
pub const MANUAL_PROXY_PROVIDER: &str = "manual-proxy";
pub const LEARNED_DIRECT_PROVIDER: &str = "learned-direct";
pub const LEARNED_PROXY_PROVIDER: &str = "learned-proxy";
pub const LEARNED_DIRECT_IP_PROVIDER: &str = "learned-direct-ip";
pub const LEARNED_PROXY_IP_PROVIDER: &str = "learned-proxy-ip";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderBehavior {
    Domain,
    IpCidr,
    Classical,
}

impl ProviderBehavior {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Domain => "domain",
            Self::IpCidr => "ipcidr",
            Self::Classical => "classical",
        }
    }
}

#[derive(Debug, Serialize)]
struct ProviderFile<'a> {
    payload: &'a [String],
}

#[derive(Debug, Error)]
pub enum RuleError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("YAML error: {0}")]
    Yaml(#[from] serde_yaml::Error),
}

/// Render a mihomo rule-provider file (`payload:` list).
pub fn render_provider(entries: &[String]) -> Result<String, RuleError> {
    let file = ProviderFile { payload: entries };
    Ok(serde_yaml::to_string(&file)?)
}

/// Atomic write used for provider files. mihomo watches the file only when
/// explicitly told via `PUT /providers/...`, so a simple rename is safe.
pub fn write_provider(path: &Path, entries: &[String]) -> Result<(), RuleError> {
    let rendered = render_provider(entries)?;
    write_atomic(path, rendered.as_bytes())
}

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), RuleError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?
        };
        #[cfg(not(unix))]
        let mut file = fs::File::create(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Normalize a pasted destination. Accepts a domain, an IP address or a CIDR.
/// Returns the canonical key and the rule kind.
pub fn normalize_rule_key(raw: &str) -> Result<(String, RuleKind), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("empty value".into());
    }
    let without_scheme = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .unwrap_or(raw)
        .trim_end_matches('.');
    let without_brackets = without_scheme.trim_matches(['[', ']']);

    if let Ok(ip) = without_brackets.parse::<std::net::IpAddr>() {
        return Ok((ip.to_string(), RuleKind::Ip));
    }
    if let Some((addr, prefix)) = without_brackets.split_once('/') {
        if prefix.parse::<u8>().is_ok() {
            if addr
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_err()
            {
                return Err(format!("invalid CIDR address: {without_brackets}"));
            }
            validate_cidr(without_brackets)?;
            return Ok((without_brackets.to_ascii_lowercase(), RuleKind::Ip));
        }
    }

    let domain_part = without_scheme.split('/').next().unwrap_or(without_scheme);
    let domain_part = domain_part
        .strip_prefix("+.")
        .or_else(|| domain_part.strip_prefix("*."))
        .unwrap_or(domain_part);
    let domain = normalize_domain(domain_part).ok_or_else(|| "invalid domain".to_string())?;
    if let Ok(ip) = domain.parse::<std::net::IpAddr>() {
        return Ok((ip.to_string(), RuleKind::Ip));
    }
    if !is_valid_domain(&domain) {
        return Err(format!("invalid domain: {domain}"));
    }
    Ok((domain, RuleKind::Domain))
}

fn validate_cidr(raw: &str) -> Result<(), String> {
    let (addr, prefix) = raw
        .split_once('/')
        .ok_or_else(|| format!("invalid CIDR: {raw}"))?;
    let ip: std::net::IpAddr = addr
        .trim_matches(['[', ']'])
        .parse()
        .map_err(|_| format!("invalid CIDR address: {raw}"))?;
    let prefix: u8 = prefix
        .parse()
        .map_err(|_| format!("invalid CIDR prefix: {raw}"))?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    if prefix > max {
        return Err(format!("invalid CIDR prefix: {raw}"));
    }
    Ok(())
}

fn is_valid_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 || !domain.contains('.') {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    })
}

/// `+` prefix is the mihomo/Clash wildcard for "domain and subdomains".
pub fn normalize_domain(raw: &str) -> Option<String> {
    let raw = raw.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return None;
    }
    let raw = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .unwrap_or(&raw);
    let raw = raw.split('/').next().unwrap_or(raw);
    let raw = raw.trim_end_matches('.');
    if raw.is_empty() || raw.contains(' ') {
        return None;
    }
    Some(raw.to_string())
}

pub fn domain_entries(rules: &[LearnedRule]) -> Vec<String> {
    rules
        .iter()
        .filter(|rule| rule.kind == RuleKind::Domain)
        .filter_map(|rule| normalize_domain(&rule.key))
        .map(|domain| format!("+.{domain}"))
        .collect()
}

pub fn ip_entries(rules: &[LearnedRule]) -> Vec<String> {
    rules
        .iter()
        .filter(|rule| rule.kind == RuleKind::Ip)
        .map(|rule| normalize_ip(&rule.key))
        .collect()
}

fn normalize_ip(raw: &str) -> String {
    let key = raw.trim().trim_matches(['[', ']']);
    if key.contains('/') {
        return key.to_string();
    }
    if key.contains(':') {
        format!("{key}/128")
    } else {
        format!("{key}/32")
    }
}

pub fn rules_for_route(rules: &[LearnedRule], route: Route, kind: RuleKind) -> Vec<String> {
    let filtered: Vec<LearnedRule> = rules
        .iter()
        .filter(|rule| {
            rule.route == route
                && rule.kind == kind
                && rule.source != crate::model::RuleSource::GeoSite
        })
        .cloned()
        .collect();
    match kind {
        RuleKind::Domain => domain_entries(&filtered),
        RuleKind::Ip => ip_entries(&filtered),
    }
}

/// Same as `rules_for_route`, but only for a specific source (manual vs
/// learned). The mihomo config has separate providers for these.
pub fn rules_for_source_route(
    rules: &[LearnedRule],
    source: crate::model::RuleSource,
    route: Route,
    kind: RuleKind,
) -> Vec<String> {
    let filtered: Vec<LearnedRule> = rules
        .iter()
        .filter(|rule| {
            rule.route == route
                && rule.kind == kind
                && rule.source == source
                && rule.source != crate::model::RuleSource::GeoSite
        })
        .cloned()
        .collect();
    match kind {
        RuleKind::Domain => domain_entries(&filtered),
        RuleKind::Ip => ip_entries(&filtered),
    }
}

/// Process rules for the classical `apps` provider.
pub fn app_payload(apps: &[AppRule]) -> Vec<String> {
    let mut out = Vec::new();
    for app in apps.iter().filter(|app| app.enabled) {
        for name in &app.process_names {
            if !name.trim().is_empty() {
                out.push(format!("PROCESS-NAME,{}", name.trim()));
            }
        }
        for path in &app.process_path_regex {
            if !path.trim().is_empty() {
                out.push(format!("PROCESS-PATH-REGEX,{}", path.trim()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RuleSource;

    fn learned(key: &str, route: Route, kind: RuleKind) -> LearnedRule {
        LearnedRule {
            key: key.into(),
            kind,
            route,
            source: RuleSource::Learned,
            pinned: false,
            confidence: 0.5,
            last_error: None,
            last_error_at: None,
            updated_at: 0,
        }
    }

    #[test]
    fn renders_domain_provider() {
        let entries = vec!["+.example.com".to_string(), "+.deepseek.com".to_string()];
        let text = render_provider(&entries).unwrap();
        assert!(text.contains("payload:"));
        assert!(text.contains("+.example.com"));
    }

    #[test]
    fn normalizes_domains_ips_and_cidrs() {
        assert_eq!(
            normalize_rule_key("https://Example.COM/path").unwrap(),
            ("example.com".to_string(), RuleKind::Domain)
        );
        assert_eq!(
            normalize_rule_key("1.2.3.4").unwrap(),
            ("1.2.3.4".to_string(), RuleKind::Ip)
        );
        assert_eq!(
            normalize_rule_key("77.88.55.0/24").unwrap(),
            ("77.88.55.0/24".to_string(), RuleKind::Ip)
        );
        assert!(normalize_rule_key("not a domain").is_err());
    }

    #[test]
    fn filters_by_route_and_kind() {
        let rules = vec![
            learned("example.com", Route::Direct, RuleKind::Domain),
            learned("proxy.example", Route::Proxy, RuleKind::Domain),
            learned("1.2.3.0/24", Route::Direct, RuleKind::Ip),
        ];
        let direct = rules_for_route(&rules, Route::Direct, RuleKind::Domain);
        assert_eq!(direct, vec!["+.example.com"]);
        let ips = rules_for_route(&rules, Route::Direct, RuleKind::Ip);
        assert_eq!(ips, vec!["1.2.3.0/24"]);
    }

    #[test]
    fn ipv4_host_is_normalized() {
        let rules = vec![learned("1.2.3.4", Route::Direct, RuleKind::Ip)];
        assert_eq!(
            rules_for_route(&rules, Route::Direct, RuleKind::Ip),
            vec!["1.2.3.4/32"]
        );
    }

    #[test]
    fn app_payload_includes_flatpak_inner_process() {
        let apps = vec![AppRule::flatpak_telegram()];
        let payload = app_payload(&apps);
        assert!(payload.contains(&"PROCESS-NAME,Telegram".to_string()));
        assert!(payload.contains(&r"PROCESS-PATH-REGEX,^/app/bin/Telegram$".to_string()));
    }
}

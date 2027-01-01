use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_yaml::Value;
use thiserror::Error;

use crate::model::{
    AppRule, LearnedRule, ModeSettings, Route, RuleKind, RuleSource, RuntimeConfig, Security,
    Server, Transport,
};
use crate::rules::{
    app_payload, render_provider, rules_for_source_route, write_provider, APPS_PROVIDER,
    LEARNED_DIRECT_IP_PROVIDER, LEARNED_DIRECT_PROVIDER, LEARNED_PROXY_IP_PROVIDER,
    LEARNED_PROXY_PROVIDER, MANUAL_DIRECT_PROVIDER, MANUAL_PROXY_PROVIDER,
};

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("YAML error: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("rule provider error: {0}")]
    Rule(#[from] crate::rules::RuleError),
    #[error("mihomo validation failed: {0}")]
    Validation(String),
}

#[derive(Debug, Clone)]
pub struct MihomoPaths {
    pub home: PathBuf,
    pub config: PathBuf,
    pub servers: PathBuf,
    pub apps: PathBuf,
    pub manual_direct: PathBuf,
    pub manual_proxy: PathBuf,
    pub learned_direct: PathBuf,
    pub learned_proxy: PathBuf,
    pub learned_direct_ip: PathBuf,
    pub learned_proxy_ip: PathBuf,
}

impl MihomoPaths {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            config: home.join("config.yaml"),
            servers: home.join("servers.yaml"),
            apps: home.join("apps.yaml"),
            manual_direct: home.join("manual-direct.yaml"),
            manual_proxy: home.join("manual-proxy.yaml"),
            learned_direct: home.join("learned-direct.yaml"),
            learned_proxy: home.join("learned-proxy.yaml"),
            learned_direct_ip: home.join("learned-direct-ip.yaml"),
            learned_proxy_ip: home.join("learned-proxy-ip.yaml"),
            home,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MihomoConfig {
    #[serde(rename = "mixed-port")]
    pub mixed_port: u16,
    #[serde(rename = "allow-lan")]
    pub allow_lan: bool,
    #[serde(rename = "bind-address")]
    pub bind_address: String,
    pub mode: String,
    #[serde(rename = "log-level")]
    pub log_level: String,
    pub ipv6: bool,
    #[serde(rename = "find-process-mode")]
    pub find_process_mode: String,
    #[serde(rename = "geodata-mode")]
    pub geodata_mode: bool,
    #[serde(rename = "geodata-loader")]
    pub geodata_loader: String,
    #[serde(rename = "geo-auto-update")]
    pub geo_auto_update: bool,
    #[serde(rename = "unified-delay")]
    pub unified_delay: bool,
    #[serde(rename = "tcp-concurrent")]
    pub tcp_concurrent: bool,
    #[serde(rename = "external-controller")]
    pub external_controller: String,
    pub secret: String,
    pub profile: Profile,
    pub sniffer: SnifferConfig,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub listeners: Vec<ListenerConfig>,
    pub tun: TunConfig,
    pub dns: DnsConfig,
    #[serde(rename = "proxy-providers")]
    pub proxy_providers: BTreeMap<String, ProxyProvider>,
    #[serde(rename = "proxy-groups")]
    pub proxy_groups: Vec<ProxyGroup>,
    #[serde(rename = "rule-providers")]
    pub rule_providers: BTreeMap<String, RuleProvider>,
    pub rules: Vec<String>,
    #[serde(rename = "sub-rules")]
    pub sub_rules: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct ListenerConfig {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub port: u16,
    pub listen: String,
    pub proxy: String,
}

/// Dedicated local HTTP proxy port that always routes through the `proxy`
/// group so daemon probes can reach the target host even before it is learned.
pub fn probe_proxy_port(mixed_port: u16) -> u16 {
    mixed_port.saturating_add(1)
}

#[derive(Debug, Serialize)]
pub struct Profile {
    #[serde(rename = "store-selected")]
    pub store_selected: bool,
    #[serde(rename = "store-fake-ip")]
    pub store_fake_ip: bool,
}

#[derive(Debug, Serialize)]
pub struct SnifferConfig {
    pub enable: bool,
    #[serde(rename = "force-dns-mapping")]
    pub force_dns_mapping: bool,
    #[serde(rename = "parse-pure-ip")]
    pub parse_pure_ip: bool,
    #[serde(rename = "override-destination")]
    pub override_destination: bool,
    pub sniff: BTreeMap<String, SniffProtocol>,
    #[serde(rename = "skip-domain")]
    pub skip_domain: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SniffProtocol {
    pub ports: Vec<Value>,
    #[serde(
        rename = "override-destination",
        skip_serializing_if = "Option::is_none"
    )]
    pub override_destination: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct TunConfig {
    pub enable: bool,
    pub stack: String,
    pub device: String,
    #[serde(rename = "auto-route")]
    pub auto_route: bool,
    #[serde(rename = "auto-redirect")]
    pub auto_redirect: bool,
    #[serde(rename = "auto-detect-interface")]
    pub auto_detect_interface: bool,
    #[serde(rename = "strict-route")]
    pub strict_route: bool,
    #[serde(rename = "dns-mode")]
    pub dns_mode: String,
    #[serde(rename = "dns-hijack")]
    pub dns_hijack: Vec<String>,
    pub mtu: u16,
    #[serde(rename = "route-exclude-address")]
    pub route_exclude_address: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct DnsConfig {
    pub enable: bool,
    pub listen: String,
    pub ipv6: bool,
    #[serde(rename = "enhanced-mode")]
    pub enhanced_mode: String,
    #[serde(rename = "respect-rules")]
    pub respect_rules: bool,
    #[serde(rename = "use-hosts")]
    pub use_hosts: bool,
    #[serde(rename = "default-nameserver")]
    pub default_nameserver: Vec<String>,
    #[serde(rename = "proxy-server-nameserver")]
    pub proxy_server_nameserver: Vec<String>,
    #[serde(rename = "direct-nameserver")]
    pub direct_nameserver: Vec<String>,
    pub nameserver: Vec<String>,
    #[serde(rename = "nameserver-policy")]
    pub nameserver_policy: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct ProxyProvider {
    #[serde(rename = "type")]
    pub kind: String,
    pub path: String,
    #[serde(rename = "health-check")]
    pub health_check: HealthCheck,
}

#[derive(Debug, Serialize)]
pub struct HealthCheck {
    pub enable: bool,
    pub url: String,
    pub interval: u64,
    pub timeout: u64,
    pub lazy: bool,
}

#[derive(Debug, Serialize)]
pub struct ProxyGroup {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_provider: Option<Vec<String>>,
    #[serde(rename = "exclude-filter", skip_serializing_if = "Option::is_none")]
    pub exclude_filter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxies: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct RuleProvider {
    #[serde(rename = "type")]
    pub kind: String,
    pub behavior: String,
    pub path: String,
}

fn russian_server_filter(servers: &[Server]) -> Option<String> {
    let ids: Vec<String> = servers
        .iter()
        .filter(|server| {
            let name = server.display_name.to_lowercase();
            name.contains("россия")
                || name.contains("russia")
                || server.host.to_lowercase().ends_with(".ru")
        })
        .map(|server| regex::escape(&server.id))
        .collect();
    if ids.is_empty() {
        None
    } else {
        Some(format!("^({})$", ids.join("|")))
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_string()).collect()
}

/// Build the mihomo config. The deepseek rules are always first; this is a
/// hard safety invariant.
pub fn build_config(
    servers: &[Server],
    apps: &[AppRule],
    learned: &[LearnedRule],
    mode: &ModeSettings,
    runtime: &RuntimeConfig,
) -> Result<MihomoConfig, ConfigError> {
    let direct_dns: Vec<String> = runtime
        .direct_dns
        .iter()
        .map(|server| format!("{server}#DIRECT"))
        .collect();
    let proxy_dns: Vec<String> = runtime
        .proxy_dns
        .iter()
        .map(|server| format!("{server}#proxy"))
        .collect();

    let mut nameserver_policy = BTreeMap::new();
    for domain in crate::MANAGEMENT_DIRECT_DOMAINS {
        nameserver_policy.insert(format!("+.{domain}"), direct_dns.clone());
    }

    let vpn_apps = vpn_app_rules(mode);
    let global_domains = global_domain_proxy_rules(mode);
    let (rules, sub_rules) = match mode.app_scope {
        crate::model::AppScope::Include => {
            let mut rules = management_rules();
            for cidr in &runtime.management_bypass {
                rules.push(format!("IP-CIDR,{cidr},DIRECT,no-resolve"));
            }
            rules.extend(global_domains);
            rules.push(format!("SUB-RULE,(RULE-SET,{APPS_PROVIDER}),vpn-apps"));
            rules.push("MATCH,DIRECT".into());
            let mut subs = BTreeMap::new();
            subs.insert("vpn-apps".into(), vpn_apps);
            (rules, subs)
        }
        crate::model::AppScope::Exclude => {
            let mut rules = management_rules();
            for cidr in &runtime.management_bypass {
                rules.push(format!("IP-CIDR,{cidr},DIRECT,no-resolve"));
            }
            rules.extend(global_domains);
            rules.push(format!("SUB-RULE,(RULE-SET,{APPS_PROVIDER}),apps-direct"));
            rules.extend(vpn_apps);
            let mut subs = BTreeMap::new();
            subs.insert("apps-direct".into(), vec!["MATCH,DIRECT".into()]);
            (rules, subs)
        }
        crate::model::AppScope::All => {
            let mut rules = management_rules();
            for cidr in &runtime.management_bypass {
                rules.push(format!("IP-CIDR,{cidr},DIRECT,no-resolve"));
            }
            rules.extend(global_domains);
            rules.extend(vpn_apps);
            (rules, BTreeMap::new())
        }
    };

    let mut rule_providers = BTreeMap::new();
    rule_providers.insert(
        APPS_PROVIDER.into(),
        RuleProvider {
            kind: "file".into(),
            behavior: "classical".into(),
            path: format!("./{APPS_PROVIDER}.yaml"),
        },
    );
    for (name, behavior) in [
        (MANUAL_DIRECT_PROVIDER, "domain"),
        (MANUAL_PROXY_PROVIDER, "domain"),
        (LEARNED_DIRECT_PROVIDER, "domain"),
        (LEARNED_PROXY_PROVIDER, "domain"),
        (LEARNED_DIRECT_IP_PROVIDER, "ipcidr"),
        (LEARNED_PROXY_IP_PROVIDER, "ipcidr"),
    ] {
        rule_providers.insert(
            name.into(),
            RuleProvider {
                kind: "file".into(),
                behavior: behavior.into(),
                path: format!("./{name}.yaml"),
            },
        );
    }

    let mut proxy_providers = BTreeMap::new();
    proxy_providers.insert(
        "servers".into(),
        ProxyProvider {
            kind: "file".into(),
            path: "./servers.yaml".into(),
            health_check: HealthCheck {
                enable: true,
                url: "https://www.gstatic.com/generate_204".into(),
                interval: 300,
                timeout: 5000,
                lazy: false,
            },
        },
    );

    let auto_exclude = russian_server_filter(servers);
    let proxy_groups = vec![
        ProxyGroup {
            name: "auto".into(),
            kind: "url-test".into(),
            use_provider: Some(vec!["servers".into()]),
            exclude_filter: auto_exclude,
            proxies: None,
            url: Some("https://www.gstatic.com/generate_204".into()),
            interval: Some(300),
            tolerance: Some(50),
        },
        ProxyGroup {
            name: "manual".into(),
            kind: "select".into(),
            use_provider: Some(vec!["servers".into()]),
            exclude_filter: None,
            proxies: None,
            url: None,
            interval: None,
            tolerance: None,
        },
        ProxyGroup {
            name: "proxy".into(),
            kind: "select".into(),
            use_provider: None,
            exclude_filter: None,
            proxies: Some(vec!["auto".into(), "manual".into()]),
            url: None,
            interval: None,
            tolerance: None,
        },
    ];

    let _ = servers; // servers live in servers.yaml; kept for API symmetry
    let _ = apps;
    let _ = learned;

    Ok(MihomoConfig {
        mixed_port: runtime.mixed_port,
        allow_lan: false,
        bind_address: "127.0.0.1".into(),
        mode: "rule".into(),
        log_level: "info".into(),
        ipv6: runtime.ipv6,
        find_process_mode: "always".into(),
        geodata_mode: runtime.geodata_mode,
        geodata_loader: "memconservative".into(),
        geo_auto_update: false,
        unified_delay: true,
        tcp_concurrent: true,
        external_controller: format!("127.0.0.1:{}", runtime.api_port),
        secret: runtime.api_secret.clone(),
        profile: Profile {
            store_selected: true,
            store_fake_ip: true,
        },
        listeners: vec![ListenerConfig {
            name: "probe-proxy".into(),
            kind: "http".into(),
            port: probe_proxy_port(runtime.mixed_port),
            listen: "127.0.0.1".into(),
            proxy: "proxy".into(),
        }],
        sniffer: SnifferConfig {
            enable: true,
            force_dns_mapping: true,
            parse_pure_ip: true,
            override_destination: true,
            sniff: {
                let mut map = BTreeMap::new();
                map.insert(
                    "HTTP".into(),
                    SniffProtocol {
                        ports: vec![Value::from(80), Value::from("8080-8880")],
                        override_destination: Some(true),
                    },
                );
                map.insert(
                    "TLS".into(),
                    SniffProtocol {
                        ports: vec![Value::from(443), Value::from(8443)],
                        override_destination: None,
                    },
                );
                map.insert(
                    "QUIC".into(),
                    SniffProtocol {
                        ports: vec![Value::from(443), Value::from(8443)],
                        override_destination: None,
                    },
                );
                map
            },
            skip_domain: strings(&["Mijia Cloud", "+.push.apple.com"]),
        },
        tun: TunConfig {
            enable: runtime.tun_enable,
            stack: "system".into(),
            device: runtime.tun_device.clone(),
            auto_route: true,
            // Disabled: auto-redirect conflicts with firewalld/WG nftables on
            // this host ("netlink receive: file exists"). auto-route still
            // captures traffic; revisit after the root acceptance test.
            auto_redirect: false,
            auto_detect_interface: true,
            strict_route: true,
            dns_mode: "hijack".into(),
            dns_hijack: strings(&["any:53"]),
            mtu: 1500,
            route_exclude_address: strings(&[
                "192.168.0.0/16",
                "10.0.0.0/8",
                "172.16.0.0/12",
                "169.254.0.0/16",
                "127.0.0.0/8",
                "224.0.0.0/4",
                "255.255.255.255/32",
            ]),
        },
        dns: DnsConfig {
            enable: true,
            listen: "127.0.0.1:1053".into(),
            ipv6: runtime.ipv6,
            enhanced_mode: "redir-host".into(),
            respect_rules: true,
            use_hosts: true,
            default_nameserver: strings(&["1.1.1.1", "8.8.8.8"]),
            proxy_server_nameserver: direct_dns.clone(),
            direct_nameserver: direct_dns.clone(),
            nameserver: proxy_dns,
            nameserver_policy,
        },
        proxy_providers,
        proxy_groups,
        rule_providers,
        rules,
        sub_rules,
    })
}

fn management_rules() -> Vec<String> {
    crate::MANAGEMENT_DIRECT_DOMAINS
        .iter()
        .map(|domain| format!("DOMAIN-SUFFIX,{domain},DIRECT"))
        .collect()
}

fn global_domain_proxy_rules(mode: &ModeSettings) -> Vec<String> {
    let mut rules = vec![
        format!("RULE-SET,{MANUAL_DIRECT_PROVIDER},DIRECT"),
        format!("RULE-SET,{MANUAL_PROXY_PROVIDER},proxy"),
    ];
    if mode.ru_direct {
        rules.push("GEOSITE,category-ru,DIRECT".into());
    }
    rules.push(format!("RULE-SET,{LEARNED_PROXY_PROVIDER},proxy"));
    rules.push(format!("RULE-SET,{LEARNED_PROXY_IP_PROVIDER},proxy"));
    rules
}

fn vpn_app_rules(mode: &ModeSettings) -> Vec<String> {
    let mut rules = vec![
        format!("RULE-SET,{MANUAL_DIRECT_PROVIDER},DIRECT"),
        format!("RULE-SET,{LEARNED_DIRECT_PROVIDER},DIRECT"),
        format!("RULE-SET,{LEARNED_DIRECT_IP_PROVIDER},DIRECT"),
    ];
    if mode.ru_direct {
        rules.push("GEOSITE,category-ru,DIRECT".into());
        rules.push("GEOIP,RU,DIRECT".into());
    }
    rules.extend(strings(&[
        "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
        "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
        "IP-CIDR,172.16.0.0/12,DIRECT,no-resolve",
        "IP-CIDR,169.254.0.0/16,DIRECT,no-resolve",
        "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
        "IP-CIDR,224.0.0.0/4,DIRECT,no-resolve",
    ]));
    rules.push(match mode.default_route {
        Route::Direct => "MATCH,DIRECT".into(),
        _ => "MATCH,proxy".into(),
    });
    rules
}

/// Serialize the config to YAML.
pub fn render_config(config: &MihomoConfig) -> Result<String, ConfigError> {
    Ok(serde_yaml::to_string(config)?)
}

/// Write the main config and all provider files. The caller should validate
/// with `mihomo -t` before starting the core.
pub fn write_all(
    paths: &MihomoPaths,
    config: &MihomoConfig,
    servers: &[Server],
    apps: &[AppRule],
    learned: &[LearnedRule],
) -> Result<(), ConfigError> {
    std::fs::create_dir_all(&paths.home)?;
    let rendered = render_config(config)?;
    crate::rules::write_atomic(&paths.config, rendered.as_bytes())?;

    write_servers(&paths.servers, servers)?;

    write_provider(&paths.apps, &app_payload(apps))?;
    write_provider(
        &paths.manual_direct,
        &rules_for_source_route(learned, RuleSource::Manual, Route::Direct, RuleKind::Domain),
    )?;
    write_provider(
        &paths.manual_proxy,
        &rules_for_source_route(learned, RuleSource::Manual, Route::Proxy, RuleKind::Domain),
    )?;
    write_provider(
        &paths.learned_direct,
        &rules_for_source_route(
            learned,
            RuleSource::Learned,
            Route::Direct,
            RuleKind::Domain,
        ),
    )?;
    write_provider(
        &paths.learned_proxy,
        &rules_for_source_route(learned, RuleSource::Learned, Route::Proxy, RuleKind::Domain),
    )?;
    let mut direct_ips =
        rules_for_source_route(learned, RuleSource::Manual, Route::Direct, RuleKind::Ip);
    direct_ips.extend(rules_for_source_route(
        learned,
        RuleSource::Learned,
        Route::Direct,
        RuleKind::Ip,
    ));
    write_provider(&paths.learned_direct_ip, &direct_ips)?;
    let mut proxy_ips =
        rules_for_source_route(learned, RuleSource::Manual, Route::Proxy, RuleKind::Ip);
    proxy_ips.extend(rules_for_source_route(
        learned,
        RuleSource::Learned,
        Route::Proxy,
        RuleKind::Ip,
    ));
    write_provider(&paths.learned_proxy_ip, &proxy_ips)?;

    Ok(())
}

/// Write the proxy-provider file used for subscription servers.
pub fn write_servers(path: &Path, servers: &[Server]) -> Result<(), ConfigError> {
    let proxies: Vec<Value> = servers
        .iter()
        .filter(|server| !server.is_placeholder())
        .map(server_to_value)
        .collect();
    let mut root = serde_yaml::Mapping::new();
    root.insert(Value::from("proxies"), Value::Sequence(proxies));
    let rendered = serde_yaml::to_string(&Value::Mapping(root))?;
    crate::rules::write_atomic(path, rendered.as_bytes())?;
    Ok(())
}

/// Convert a server into the mihomo proxy mapping used in `servers.yaml`.
pub fn server_to_value(server: &Server) -> Value {
    let mut map = serde_yaml::Mapping::new();
    let mut insert = |key: &str, value: Value| {
        map.insert(Value::from(key), value);
    };
    insert("name", Value::from(server.id.as_str()));
    match server.protocol {
        crate::model::Protocol::Vless => {
            insert("type", Value::from("vless"));
            insert("server", Value::from(server.host.as_str()));
            insert("port", Value::from(server.port as u64));
            insert("uuid", Value::from(server.secret.as_str()));
            insert("udp", Value::from(true));
            insert(
                "network",
                Value::from(match server.transport {
                    Transport::Xhttp => "xhttp",
                    Transport::Ws => "ws",
                    Transport::Grpc => "grpc",
                    Transport::HttpUpgrade => "httpupgrade",
                    Transport::Quic => "quic",
                    Transport::Tcp => "tcp",
                }),
            );
            insert("tls", Value::from(server.security != Security::None));
            if let Some(sni) = &server.sni {
                insert("servername", Value::from(sni.as_str()));
            }
            insert(
                "client-fingerprint",
                Value::from(server.fingerprint.as_deref().unwrap_or("chrome")),
            );
            if let Some(flow) = &server.flow {
                insert("flow", Value::from(flow.as_str()));
            }
            if !server.alpn.is_empty() {
                insert(
                    "alpn",
                    Value::Sequence(
                        server
                            .alpn
                            .iter()
                            .map(|v| Value::from(v.as_str()))
                            .collect(),
                    ),
                );
            }
            if server.security == Security::Reality {
                let mut reality = serde_yaml::Mapping::new();
                reality.insert(
                    Value::from("public-key"),
                    Value::from(server.reality_public_key.as_deref().unwrap_or("")),
                );
                reality.insert(
                    Value::from("short-id"),
                    Value::from(server.reality_short_id.as_deref().unwrap_or("")),
                );
                insert("reality-opts", Value::Mapping(reality));
            }
            if server.skip_cert_verify {
                insert("skip-cert-verify", Value::from(true));
            }
            if let Some(xhttp) = &server.xhttp {
                let mut opts = serde_yaml::Mapping::new();
                if let Some(path) = &xhttp.path {
                    opts.insert(Value::from("path"), Value::from(path.as_str()));
                }
                if let Some(host) = &xhttp.host {
                    opts.insert(Value::from("host"), Value::from(host.as_str()));
                }
                if let Some(mode) = &xhttp.mode {
                    opts.insert(Value::from("mode"), Value::from(mode.as_str()));
                }
                let mapping = [
                    ("xPaddingKey", "x-padding-key"),
                    ("uplinkDataKey", "uplink-data-key"),
                    ("xPaddingHeader", "x-padding-header"),
                    ("xPaddingMethod", "x-padding-method"),
                    ("uplinkHTTPMethod", "uplink-http-method"),
                    ("xPaddingObfsMode", "x-padding-obfs-mode"),
                    ("xPaddingPlacement", "x-padding-placement"),
                    ("scMaxEachPostBytes", "sc-max-each-post-bytes"),
                    ("uplinkDataPlacement", "uplink-data-placement"),
                    ("scMinPostsIntervalMs", "sc-min-posts-interval-ms"),
                ];
                for (src, dst) in mapping {
                    if let Some(value) = xhttp.extra.get(src) {
                        opts.insert(Value::from(dst), value_to_yaml(value));
                    }
                }
                insert("xhttp-opts", Value::Mapping(opts));
            }
            insert_transport_opts(&mut map, server);
        }
        crate::model::Protocol::Hysteria2 => {
            insert("type", Value::from("hysteria2"));
            insert("server", Value::from(server.host.as_str()));
            insert("port", Value::from(server.port as u64));
            insert("password", Value::from(server.secret.as_str()));
            insert("udp", Value::from(true));
            if let Some(sni) = &server.sni {
                insert("sni", Value::from(sni.as_str()));
            }
            if !server.alpn.is_empty() {
                insert(
                    "alpn",
                    Value::Sequence(
                        server
                            .alpn
                            .iter()
                            .map(|v| Value::from(v.as_str()))
                            .collect(),
                    ),
                );
            }
            if server.skip_cert_verify {
                insert("skip-cert-verify", Value::from(true));
            }
        }
        crate::model::Protocol::Trojan => {
            insert("type", Value::from("trojan"));
            insert("server", Value::from(server.host.as_str()));
            insert("port", Value::from(server.port as u64));
            insert("password", Value::from(server.secret.as_str()));
            insert("udp", Value::from(server.udp));
            if let Some(sni) = &server.sni {
                insert("sni", Value::from(sni.as_str()));
            }
            if !server.alpn.is_empty() {
                insert(
                    "alpn",
                    Value::Sequence(
                        server
                            .alpn
                            .iter()
                            .map(|v| Value::from(v.as_str()))
                            .collect(),
                    ),
                );
            }
            if let Some(fp) = &server.fingerprint {
                insert("client-fingerprint", Value::from(fp.as_str()));
            }
            if server.skip_cert_verify {
                insert("skip-cert-verify", Value::from(true));
            }
            if server.transport != Transport::Tcp {
                insert(
                    "network",
                    Value::from(match server.transport {
                        Transport::Ws => "ws",
                        Transport::Grpc => "grpc",
                        Transport::HttpUpgrade => "httpupgrade",
                        Transport::Xhttp => "xhttp",
                        Transport::Quic => "quic",
                        Transport::Tcp => "tcp",
                    }),
                );
            }
            insert_transport_opts(&mut map, server);
        }
        crate::model::Protocol::Shadowsocks => {
            insert("type", Value::from("ss"));
            insert("server", Value::from(server.host.as_str()));
            insert("port", Value::from(server.port as u64));
            insert(
                "cipher",
                Value::from(server.cipher.as_deref().unwrap_or("aes-256-gcm")),
            );
            insert("password", Value::from(server.secret.as_str()));
            insert("udp", Value::from(server.udp));
        }
        crate::model::Protocol::Vmess => {
            insert("type", Value::from("vmess"));
            insert("server", Value::from(server.host.as_str()));
            insert("port", Value::from(server.port as u64));
            insert("uuid", Value::from(server.secret.as_str()));
            insert("alterId", Value::from(server.alter_id.unwrap_or(0) as u64));
            insert(
                "cipher",
                Value::from(server.cipher.as_deref().unwrap_or("auto")),
            );
            insert("udp", Value::from(server.udp));
            insert("tls", Value::from(server.security != Security::None));
            if let Some(sni) = &server.sni {
                insert("servername", Value::from(sni.as_str()));
            }
            if !server.alpn.is_empty() {
                insert(
                    "alpn",
                    Value::Sequence(
                        server
                            .alpn
                            .iter()
                            .map(|v| Value::from(v.as_str()))
                            .collect(),
                    ),
                );
            }
            if let Some(fp) = &server.fingerprint {
                insert("client-fingerprint", Value::from(fp.as_str()));
            }
            if server.skip_cert_verify {
                insert("skip-cert-verify", Value::from(true));
            }
            if server.transport != Transport::Tcp {
                insert(
                    "network",
                    Value::from(match server.transport {
                        Transport::Ws => "ws",
                        Transport::Grpc => "grpc",
                        Transport::HttpUpgrade => "httpupgrade",
                        Transport::Xhttp => "xhttp",
                        Transport::Quic => "quic",
                        Transport::Tcp => "tcp",
                    }),
                );
            }
            insert_transport_opts(&mut map, server);
        }
    }
    Value::Mapping(map)
}

fn insert_transport_opts(map: &mut serde_yaml::Mapping, server: &Server) {
    match server.transport {
        Transport::Ws | Transport::HttpUpgrade => {
            let mut opts = serde_yaml::Mapping::new();
            if let Some(path) = &server.ws_path {
                opts.insert(Value::from("path"), Value::from(path.as_str()));
            }
            if let Some(host) = &server.ws_host {
                let mut headers = serde_yaml::Mapping::new();
                headers.insert(Value::from("Host"), Value::from(host.as_str()));
                opts.insert(Value::from("headers"), Value::Mapping(headers));
            }
            if !opts.is_empty() {
                map.insert(Value::from("ws-opts"), Value::Mapping(opts));
            }
        }
        Transport::Grpc => {
            if let Some(svc) = &server.grpc_service {
                let mut opts = serde_yaml::Mapping::new();
                opts.insert(Value::from("grpc-service-name"), Value::from(svc.as_str()));
                map.insert(Value::from("grpc-opts"), Value::Mapping(opts));
            }
        }
        _ => {}
    }
}

fn value_to_yaml(value: &serde_json::Value) -> Value {
    match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(v) => Value::from(*v),
        serde_json::Value::Number(v) => {
            if let Some(i) = v.as_i64() {
                Value::from(i)
            } else if let Some(f) = v.as_f64() {
                Value::from(f)
            } else {
                Value::from(v.to_string())
            }
        }
        serde_json::Value::String(v) => Value::from(v.as_str()),
        serde_json::Value::Array(values) => {
            Value::Sequence(values.iter().map(value_to_yaml).collect())
        }
        serde_json::Value::Object(map) => Value::Mapping(
            map.iter()
                .map(|(k, v)| (Value::from(k.as_str()), value_to_yaml(v)))
                .collect(),
        ),
    }
}

/// Run `mihomo -t` for a generated config.
pub fn validate(mihomo_bin: &Path, paths: &MihomoPaths) -> Result<(), ConfigError> {
    let output = std::process::Command::new(mihomo_bin)
        .arg("-t")
        .arg("-d")
        .arg(&paths.home)
        .arg("-f")
        .arg(&paths.config)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(ConfigError::Validation(format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

/// Render the managed direct/learned provider files from the rule list.
/// `source` filtering is done by the caller via `rules_for_route`.
pub fn provider_entries_for(learned: &[LearnedRule], route: Route, kind: RuleKind) -> Vec<String> {
    rules_for_source_route(learned, RuleSource::Learned, route, kind)
}

/// Convenience for tests/CLI: render a provider without writing.
pub fn render_provider_entries(entries: &[String]) -> Result<String, ConfigError> {
    Ok(render_provider(entries)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppScope, Protocol, RuleSource, Security, Transport};

    fn server() -> Server {
        Server {
            id: "srv-01".into(),
            display_name: "Test".into(),
            protocol: Protocol::Hysteria2,
            host: "example.com".into(),
            port: 443,
            secret: "secret".into(),
            transport: Transport::Tcp,
            security: Security::Tls,
            sni: Some("example.com".into()),
            alpn: vec![],
            fingerprint: None,
            flow: None,
            reality_public_key: None,
            reality_short_id: None,
            xhttp: None,
            udp: true,
            fragment: None,
            cipher: None,
            alter_id: None,
            ws_path: None,
            ws_host: None,
            grpc_service: None,
            skip_cert_verify: false,
        }
    }

    #[test]
    fn serializes_trojan_ss_and_vmess() {
        let mut s = server();
        s.protocol = Protocol::Trojan;
        s.transport = Transport::Ws;
        s.ws_path = Some("/ws".into());
        s.ws_host = Some("cdn.example.com".into());
        s.skip_cert_verify = true;
        let v = server_to_value(&s);
        assert_eq!(v["type"].as_str(), Some("trojan"));
        assert_eq!(v["skip-cert-verify"].as_bool(), Some(true));
        assert_eq!(v["ws-opts"]["path"].as_str(), Some("/ws"));

        let mut ss = server();
        ss.protocol = Protocol::Shadowsocks;
        ss.cipher = Some("chacha20-ietf-poly1305".into());
        let v = server_to_value(&ss);
        assert_eq!(v["type"].as_str(), Some("ss"));
        assert_eq!(v["cipher"].as_str(), Some("chacha20-ietf-poly1305"));

        let mut vm = server();
        vm.protocol = Protocol::Vmess;
        vm.cipher = Some("auto".into());
        vm.alter_id = Some(0);
        vm.transport = Transport::Grpc;
        vm.grpc_service = Some("svc".into());
        let v = server_to_value(&vm);
        assert_eq!(v["type"].as_str(), Some("vmess"));
        assert_eq!(v["alterId"].as_u64(), Some(0));
        assert_eq!(v["grpc-opts"]["grpc-service-name"].as_str(), Some("svc"));
    }

    fn learned() -> Vec<LearnedRule> {
        vec![
            LearnedRule {
                key: "example.org".into(),
                kind: RuleKind::Domain,
                route: Route::Proxy,
                source: RuleSource::Learned,
                pinned: false,
                confidence: 0.8,
                last_error: None,
                last_error_at: None,
                updated_at: 0,
            },
            LearnedRule {
                key: "203.0.113.0/24".into(),
                kind: RuleKind::Ip,
                route: Route::Direct,
                source: RuleSource::Learned,
                pinned: false,
                confidence: 0.8,
                last_error: None,
                last_error_at: None,
                updated_at: 0,
            },
        ]
    }

    #[test]
    fn russian_server_is_excluded_from_auto_only() {
        let mut russian = server();
        russian.id = "srv-ru".into();
        russian.display_name = "🇷🇺 Россия".into();
        let config = build_config(
            &[server(), russian],
            &[],
            &[],
            &ModeSettings::default(),
            &RuntimeConfig::default(),
        )
        .unwrap();
        let auto = config
            .proxy_groups
            .iter()
            .find(|group| group.name == "auto")
            .unwrap();
        let manual = config
            .proxy_groups
            .iter()
            .find(|group| group.name == "manual")
            .unwrap();
        assert!(auto
            .exclude_filter
            .as_deref()
            .unwrap_or_default()
            .contains("srv"));
        assert!(manual.exclude_filter.is_none());
    }

    #[test]
    fn deepseek_rules_are_first() {
        let config = build_config(
            &[server()],
            &[],
            &learned(),
            &ModeSettings::default(),
            &RuntimeConfig::default(),
        )
        .unwrap();
        assert_eq!(config.rules[0], "DOMAIN-SUFFIX,deepseek.com,DIRECT");
        assert_eq!(config.rules[1], "DOMAIN-SUFFIX,deepseek.ai,DIRECT");
        assert_eq!(config.rules[2], "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve");
        assert!(config
            .rules
            .iter()
            .any(|r| r == "RULE-SET,manual-proxy,proxy"));
        let subrule = config
            .rules
            .iter()
            .position(|r| r.starts_with("SUB-RULE,(RULE-SET,apps)"))
            .unwrap();
        assert!(
            config
                .rules
                .iter()
                .position(|r| r == "RULE-SET,manual-proxy,proxy")
                .unwrap()
                < subrule
        );
        assert!(!config.sub_rules["vpn-apps"]
            .iter()
            .any(|r| r.contains("manual-proxy") || r.contains("learned-proxy")));
        let manual_direct = config
            .rules
            .iter()
            .position(|r| r == "RULE-SET,manual-direct,DIRECT")
            .unwrap();
        let manual_proxy = config
            .rules
            .iter()
            .position(|r| r == "RULE-SET,manual-proxy,proxy")
            .unwrap();
        let ru_geosite = config
            .rules
            .iter()
            .position(|r| r == "GEOSITE,category-ru,DIRECT")
            .unwrap();
        let learned_proxy = config
            .rules
            .iter()
            .position(|r| r == "RULE-SET,learned-proxy,proxy")
            .unwrap();
        assert!(manual_direct < manual_proxy);
        assert!(manual_proxy < ru_geosite);
        assert!(ru_geosite < learned_proxy);
        assert_eq!(config.listeners.len(), 1);
        assert_eq!(config.listeners[0].name, "probe-proxy");
        assert_eq!(config.listeners[0].port, 7891);
        assert_eq!(config.listeners[0].proxy, "proxy");
    }

    #[test]
    fn dns_deepseek_is_direct() {
        let config = build_config(
            &[server()],
            &[],
            &[],
            &ModeSettings::default(),
            &RuntimeConfig::default(),
        )
        .unwrap();
        let policy = config.dns.nameserver_policy.get("+.deepseek.com").unwrap();
        assert!(policy.iter().all(|s| s.ends_with("#DIRECT")));
    }

    #[test]
    fn all_scope_has_no_app_subrule() {
        let mode = ModeSettings {
            app_scope: AppScope::All,
            ..ModeSettings::default()
        };
        let config = build_config(&[server()], &[], &[], &mode, &RuntimeConfig::default()).unwrap();
        assert!(!config.rules.iter().any(|r| r.starts_with("SUB-RULE")));
        assert!(config.rules.iter().any(|r| r == "MATCH,proxy"));
    }

    #[test]
    fn exclude_scope_uses_apps_direct_subrule() {
        let mode = ModeSettings {
            app_scope: AppScope::Exclude,
            ..ModeSettings::default()
        };
        let config = build_config(&[server()], &[], &[], &mode, &RuntimeConfig::default()).unwrap();
        assert!(config
            .rules
            .iter()
            .any(|r| r == "SUB-RULE,(RULE-SET,apps),apps-direct"));
        assert_eq!(config.sub_rules["apps-direct"], vec!["MATCH,DIRECT"]);
    }

    #[test]
    fn manual_ip_rules_have_providers() {
        let mut manual_ip = crate::model::LearnedRule {
            key: "149.154.167.41".into(),
            kind: crate::model::RuleKind::Ip,
            route: crate::model::Route::Proxy,
            source: crate::model::RuleSource::Manual,
            pinned: true,
            confidence: 1.0,
            last_error: None,
            last_error_at: None,
            updated_at: 0,
        };
        let config = build_config(
            &[server()],
            &[],
            &[manual_ip.clone()],
            &ModeSettings::default(),
            &RuntimeConfig::default(),
        )
        .unwrap();
        assert!(config
            .rules
            .iter()
            .any(|r| r == "RULE-SET,learned-proxy-ip,proxy"));
        assert!(config.rule_providers.contains_key("learned-proxy-ip"));
        manual_ip.route = crate::model::Route::Direct;
        let config = build_config(
            &[server()],
            &[],
            &[manual_ip],
            &ModeSettings::default(),
            &RuntimeConfig::default(),
        )
        .unwrap();
        assert!(config.sub_rules["vpn-apps"]
            .iter()
            .any(|r| r == "RULE-SET,learned-direct-ip,DIRECT"));
    }

    #[test]
    fn server_to_value_maps_hysteria2() {
        let value = server_to_value(&server());
        let text = serde_yaml::to_string(&value).unwrap();
        assert!(text.contains("type: hysteria2"));
        assert!(text.contains("password: secret"));
    }
}

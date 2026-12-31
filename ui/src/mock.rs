//! In-memory daemon used by the prototype.
//!
//! Everything here is mock data, but the shapes are the real ones: replacing
//! MockDaemonClient with UnixSocketDaemonClient requires no UI change.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;

use crate::client::{ClientError, DaemonClient, Result};
use crate::model::*;

pub struct MockDaemonClient {
    state: Rc<RefCell<MockState>>,
    broken: bool,
}

struct MockState {
    status: Status,
    apps: Vec<AppEntry>,
    processes: Vec<ProcessInfo>,
    domains: Vec<DestinationRule>,
    servers: Vec<ServerEntry>,
    subscription: SubscriptionInfo,
    routing: RoutingSettings,
    settings: AppSettings,
    logs: Vec<LogEntry>,
}

fn app(
    id: &str,
    name: &str,
    names: &[&str],
    regex: &[&str],
    enabled: bool,
    source: AppSource,
    last_seen: &str,
) -> AppEntry {
    AppEntry {
        id: id.to_string(),
        display_name: name.to_string(),
        process_names: names.iter().map(|value| value.to_string()).collect(),
        path_regex: regex.iter().map(|value| value.to_string()).collect(),
        enabled,
        source,
        last_seen: if last_seen.is_empty() {
            None
        } else {
            Some(last_seen.to_string())
        },
    }
}

fn rule(
    key: &str,
    kind: RuleKind,
    route: Route,
    source: RuleSource,
    pinned: bool,
    confidence: f64,
    last_error: Option<&str>,
    updated_at: i64,
) -> DestinationRule {
    DestinationRule {
        key: key.to_string(),
        kind,
        route,
        source,
        pinned,
        confidence,
        last_error: last_error.map(|value| value.to_string()),
        last_error_at: last_error.map(|_| updated_at),
        updated_at,
    }
}

fn log(at: &str, level: LogLevel, kind: LogKind, message: &str, detail: &str) -> LogEntry {
    LogEntry {
        at: at.to_string(),
        level,
        kind,
        message: message.to_string(),
        detail: detail.to_string(),
    }
}

impl MockState {
    fn seeded() -> Self {
        Self {
            status: Status {
                connection: ConnectionState::Connected,
                configured: true,
                nft_available: true,
                preset: ModePreset::Selected,
                server: Some("Германия — Франкфурт".to_string()),
                server_group: Some("Автовыбор".to_string()),
                latency_ms: Some(61),
                traffic: TrafficStats {
                    up_total: 212 * 1024 * 1024,
                    down_total: 3 * 1024 * 1024 * 1024,
                    up_rate: 14 * 1024,
                    down_rate: 640 * 1024,
                },
                ipv6_blocked: true,
                fail_open: true,
                tun_device: "vpnsplit0".to_string(),
                uptime_secs: Some(8_124),
                daemon_version: Some("0.1.0-mock".to_string()),
                last_error: None,
            },
            apps: seeded_apps(),
            processes: seeded_processes(),
            domains: seeded_domains(),
            servers: seeded_servers(),
            subscription: SubscriptionInfo {
                used_bytes: 68 * 1024 * 1024 * 1024 + 412 * 1024 * 1024,
                total_bytes: 200 * 1024 * 1024 * 1024,
                expire_at: Some(1_800_000_000),
                updated_at: Some(1_790_640_000),
                url_masked: "https://sub.example.com/api/v1/client/subscribe?token=***f3a9"
                    .to_string(),
                server_count: 42,
            },
            routing: RoutingSettings::default(),
            settings: AppSettings {
                subscription_url_masked:
                    "https://sub.example.com/api/v1/client/subscribe?token=***f3a9".to_string(),
                subscription_url_set: true,
                hwid: "mock-hwid-0001".to_string(),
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
            },
            logs: seeded_logs(),
        }
    }
}

fn seeded_apps() -> Vec<AppEntry> {
    vec![
        app(
            "telegram",
            "Telegram",
            &["Telegram", "telegram-desktop", "org.telegram.desktop"],
            &["^/app/bin/Telegram$"],
            true,
            AppSource::Seed,
            "2 мин назад",
        ),
        app(
            "ayugram",
            "AyuGram Desktop",
            &["AyuGram", "ayugram-desktop"],
            &["^/app/bin/AyuGram$", "^.*/AyuGram\\.AppImage$"],
            true,
            AppSource::Seed,
            "только что",
        ),
        app(
            "firefox",
            "Firefox",
            &["firefox"],
            &[],
            false,
            AppSource::Manual,
            "1 ч назад",
        ),
    ]
}

fn seeded_processes() -> Vec<ProcessInfo> {
    vec![
        ProcessInfo {
            pid: 4122,
            name: "Telegram".to_string(),
            exe: "/app/bin/Telegram".to_string(),
            flatpak_id: Some("org.telegram.desktop".to_string()),
            helper: false,
            already_added: true,
        },
        ProcessInfo {
            pid: 5510,
            name: "AyuGram".to_string(),
            exe: "/var/home/user/Applications/AyuGram.AppImage".to_string(),
            flatpak_id: None,
            helper: false,
            already_added: true,
        },
        ProcessInfo {
            pid: 2210,
            name: "firefox".to_string(),
            exe: "/usr/lib64/firefox/firefox".to_string(),
            flatpak_id: None,
            helper: false,
            already_added: true,
        },
        ProcessInfo {
            pid: 3301,
            name: "code".to_string(),
            exe: "/usr/share/code/code".to_string(),
            flatpak_id: None,
            helper: false,
            already_added: false,
        },
        ProcessInfo {
            pid: 6120,
            name: "spotify".to_string(),
            exe: "/app/spotify/spotify".to_string(),
            flatpak_id: Some("com.spotify.Client".to_string()),
            helper: false,
            already_added: false,
        },
        ProcessInfo {
            pid: 7012,
            name: "Discord".to_string(),
            exe: "/usr/lib64/discord/Discord".to_string(),
            flatpak_id: None,
            helper: false,
            already_added: false,
        },
        ProcessInfo {
            pid: 4410,
            name: "qbittorrent".to_string(),
            exe: "/usr/bin/qbittorrent".to_string(),
            flatpak_id: None,
            helper: false,
            already_added: false,
        },
        ProcessInfo {
            pid: 880,
            name: "steam".to_string(),
            exe: "/usr/bin/steam".to_string(),
            flatpak_id: None,
            helper: false,
            already_added: false,
        },
    ]
}

fn seeded_domains() -> Vec<DestinationRule> {
    vec![
        rule(
            "telegram.org",
            RuleKind::Domain,
            Route::Proxy,
            RuleSource::Learned,
            false,
            0.94,
            None,
            1_790_640_000,
        ),
        rule(
            "api.telegram.org",
            RuleKind::Domain,
            Route::Proxy,
            RuleSource::Learned,
            false,
            0.88,
            None,
            1_790_610_000,
        ),
        rule(
            "t.me",
            RuleKind::Domain,
            Route::Proxy,
            RuleSource::Manual,
            true,
            1.0,
            None,
            1_790_500_000,
        ),
        rule(
            "youtube.com",
            RuleKind::Domain,
            Route::Proxy,
            RuleSource::Learned,
            false,
            0.61,
            Some("соединение сброшено удалённой стороной"),
            1_790_580_000,
        ),
        rule(
            "github.com",
            RuleKind::Domain,
            Route::Proxy,
            RuleSource::Learned,
            false,
            0.42,
            Some("тайм-аут TLS-рукопожатия"),
            1_790_560_000,
        ),
        rule(
            "ya.ru",
            RuleKind::Domain,
            Route::Direct,
            RuleSource::Manual,
            true,
            1.0,
            None,
            1_790_400_000,
        ),
        rule(
            "sberbank.ru",
            RuleKind::Domain,
            Route::Direct,
            RuleSource::Learned,
            false,
            0.97,
            None,
            1_790_620_000,
        ),
        rule(
            "77.88.55.0/24",
            RuleKind::Ip,
            Route::Direct,
            RuleSource::Learned,
            false,
            0.55,
            None,
            1_790_300_000,
        ),
    ]
}

fn seeded_servers() -> Vec<ServerEntry> {
    vec![
        ServerEntry {
            id: "nl-ams-1".to_string(),
            display_name: "Нидерланды — Амстердам".to_string(),
            protocol: "vless".to_string(),
            host: "nl-ams.example.net".to_string(),
            port: 443,
            group: "Автовыбор".to_string(),
            latency_ms: Some(48),
            available: true,
            selected: false,
            placeholder: false,
        },
        ServerEntry {
            id: "de-fra-1".to_string(),
            display_name: "Германия — Франкфурт".to_string(),
            protocol: "vless".to_string(),
            host: "de-fra.example.net".to_string(),
            port: 443,
            group: "Автовыбор".to_string(),
            latency_ms: Some(61),
            available: true,
            selected: true,
            placeholder: false,
        },
        ServerEntry {
            id: "fi-hel-1".to_string(),
            display_name: "Финляндия — Хельсинки".to_string(),
            protocol: "hysteria2".to_string(),
            host: "fi-hel.example.net".to_string(),
            port: 8443,
            group: "Автовыбор".to_string(),
            latency_ms: Some(79),
            available: true,
            selected: false,
            placeholder: false,
        },
        ServerEntry {
            id: "tr-ist-1".to_string(),
            display_name: "Турция — Стамбул".to_string(),
            protocol: "trojan".to_string(),
            host: "tr-ist.example.net".to_string(),
            port: 443,
            group: "Автовыбор".to_string(),
            latency_ms: Some(132),
            available: true,
            selected: false,
            placeholder: false,
        },
        ServerEntry {
            id: "jp-tok-1".to_string(),
            display_name: "Япония — Токио".to_string(),
            protocol: "vless".to_string(),
            host: "jp-tok.example.net".to_string(),
            port: 443,
            group: "Резерв".to_string(),
            latency_ms: Some(210),
            available: true,
            selected: false,
            placeholder: false,
        },
        ServerEntry {
            id: "us-nyc-1".to_string(),
            display_name: "США — Нью-Йорк".to_string(),
            protocol: "vmess".to_string(),
            host: "virtual".to_string(),
            port: 0,
            group: "Резерв".to_string(),
            latency_ms: None,
            available: false,
            selected: false,
            placeholder: true,
        },
    ]
}

fn seeded_logs() -> Vec<LogEntry> {
    vec![
        log(
            "12:04:41",
            LogLevel::Info,
            LogKind::Rule,
            "github.com изучен: через VPN",
            "вторая успешная проверка подряд, уверенность 42% → 48%",
        ),
        log(
            "12:04:12",
            LogLevel::Warning,
            LogKind::Rule,
            "прямая попытка github.com не удалась",
            "тайм-аут TLS-рукопожатия через 5 с, переход на изученный маршрут",
        ),
        log(
            "12:03:58",
            LogLevel::Info,
            LogKind::App,
            "AyuGram совпал со списком",
            "pid 5510 /var/home/user/Applications/AyuGram.AppImage",
        ),
        log(
            "12:02:30",
            LogLevel::Info,
            LogKind::Connection,
            "Проверка задержки завершена",
            "de-fra-1 61 мс, nl-ams-1 48 мс, fi-hel-1 79 мс",
        ),
        log(
            "12:01:07",
            LogLevel::Error,
            LogKind::Connection,
            "Сервер us-nyc-1 пропущен",
            "хост — заглушка, в подписке нет адреса",
        ),
        log(
            "11:58:44",
            LogLevel::Info,
            LogKind::Rule,
            "sberbank.ru оставлен напрямую",
            "правило RU напрямую, уверенность 97%",
        ),
        log(
            "11:56:12",
            LogLevel::Info,
            LogKind::Subscription,
            "Подписка обновлена",
            "42 сервера, использовано 68,4 ГБ из 200 ГБ, действует до 2027-01-15",
        ),
        log(
            "11:54:03",
            LogLevel::Info,
            LogKind::Daemon,
            "vpnsplitd запущен",
            "управляющий сокет /run/vpn-split/control.sock",
        ),
        log(
            "11:53:59",
            LogLevel::Info,
            LogKind::Daemon,
            "ядро mihomo запущено",
            "/usr/lib/vpn-split/mihomo, tun vpnsplit0, IPv6 заблокирован",
        ),
        log(
            "11:51:30",
            LogLevel::Warning,
            LogKind::App,
            "Замечен новый процесс: qbittorrent",
            "нет в списке, остаётся напрямую",
        ),
    ]
}

impl MockDaemonClient {
    pub fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(MockState::seeded())),
            broken: false,
        }
    }

    /// Every call fails. Useful to look at the error banner and empty states:
    /// run with VPNSPLIT_MOCK=fail.
    pub fn broken() -> Self {
        Self {
            state: Rc::new(RefCell::new(MockState::seeded())),
            broken: true,
        }
    }

    fn guard(&self) -> Result<()> {
        if self.broken {
            Err(ClientError::unavailable(
                "vpnsplitd недоступен (VPNSPLIT_MOCK=fail)",
            ))
        } else {
            Ok(())
        }
    }
}

impl Default for MockDaemonClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait(?Send)]
impl DaemonClient for MockDaemonClient {
    async fn status(&self) -> Result<Status> {
        self.guard()?;
        Ok(self.state.borrow().status.clone())
    }

    async fn list_apps(&self) -> Result<Vec<AppEntry>> {
        self.guard()?;
        Ok(self.state.borrow().apps.clone())
    }

    async fn add_app(&self, app: NewApp) -> Result<AppEntry> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        let id = if app.id.is_empty() {
            slugify(&app.display_name)
        } else {
            app.id.clone()
        };
        let entry = AppEntry {
            id: id.clone(),
            display_name: app.display_name,
            process_names: app.process_names,
            path_regex: app.path_regex,
            enabled: true,
            source: AppSource::Manual,
            last_seen: Some("только что".to_string()),
        };
        if let Some(existing) = state.apps.iter_mut().find(|item| item.id == id) {
            *existing = entry.clone();
        } else {
            state.apps.push(entry.clone());
        }
        Ok(entry)
    }

    async fn set_app_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        if let Some(item) = state.apps.iter_mut().find(|item| item.id == id) {
            item.enabled = enabled;
            Ok(())
        } else {
            Err(ClientError::rejected(format!("неизвестный id приложения {id}")))
        }
    }

    async fn remove_app(&self, id: &str) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        state.apps.retain(|item| item.id != id);
        Ok(())
    }

    async fn list_processes(&self) -> Result<Vec<ProcessInfo>> {
        self.guard()?;
        let state = self.state.borrow();
        let mut processes = state.processes.clone();
        for process in &mut processes {
            process.already_added = state
                .apps
                .iter()
                .any(|app| app.process_names.iter().any(|name| name == &process.name));
        }
        Ok(processes)
    }

    async fn list_domains(&self) -> Result<Vec<DestinationRule>> {
        self.guard()?;
        Ok(self.state.borrow().domains.clone())
    }

    async fn list_learned(&self) -> Result<Vec<LearnedEntry>> {
        self.guard()?;
        let state = self.state.borrow();
        Ok(state
            .domains
            .iter()
            .filter(|rule| rule.source == RuleSource::Learned)
            .map(|rule| LearnedEntry {
                key: rule.key.clone(),
                route: rule.route,
                confidence: rule.confidence,
                last_error: rule.last_error.clone(),
                last_error_at: rule.last_error_at,
                updated_at: rule.updated_at,
                frozen: false,
                frozen_until: None,
                switches_24h: 0,
            })
            .collect())
    }

    async fn learned_history(&self, key: Option<&str>, limit: usize) -> Result<Vec<LearningEvent>> {
        self.guard()?;
        let state = self.state.borrow();
        let mut events = Vec::new();
        for rule in &state.domains {
            if key.map(|key| key != rule.key).unwrap_or(false) {
                continue;
            }
            if rule.last_error.is_some() {
                events.push(LearningEvent {
                    key: rule.key.clone(),
                    route: Some(rule.route),
                    outcome: "failure".to_string(),
                    error_class: Some("Timeout".to_string()),
                    destination: None,
                    process: None,
                    ts: rule.updated_at,
                });
                events.push(LearningEvent {
                    key: rule.key.clone(),
                    route: Some(rule.route),
                    outcome: "switch".to_string(),
                    error_class: None,
                    destination: None,
                    process: None,
                    ts: rule.updated_at + 1,
                });
            }
        }
        events.sort_by_key(|event| std::cmp::Reverse(event.ts));
        events.truncate(limit);
        Ok(events)
    }

    async fn reset_all_learned(&self) -> Result<usize> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        let before = state.domains.len();
        state.domains.retain(|rule| rule.source != RuleSource::Learned);
        Ok(before - state.domains.len())
    }

    async fn add_domains(&self, keys: Vec<String>, route: Route) -> Result<BulkAddResult> {
        let mut result = BulkAddResult::default();
        for key in keys {
            match self
                .add_domain(NewDomain {
                    key: key.clone(),
                    route,
                    pinned: true,
                })
                .await
            {
                Ok(_) => result.added.push(key),
                Err(error) => result.failed.push((key, error.to_string())),
            }
        }
        Ok(result)
    }

    async fn add_domain(&self, domain: NewDomain) -> Result<DestinationRule> {
        self.guard()?;
        let key = domain.key.trim().to_string();
        if key.is_empty() {
            return Err(ClientError::rejected("направление не задано"));
        }
        let kind = if key.contains('/') || key.parse::<std::net::IpAddr>().is_ok() {
            RuleKind::Ip
        } else {
            RuleKind::Domain
        };
        let entry = DestinationRule {
            key: key.clone(),
            kind,
            route: domain.route,
            source: RuleSource::Manual,
            pinned: domain.pinned,
            confidence: 1.0,
            last_error: None,
            last_error_at: None,
            updated_at: 1_790_650_000,
        };
        let mut state = self.state.borrow_mut();
        if let Some(existing) = state.domains.iter_mut().find(|item| item.key == key) {
            *existing = entry.clone();
        } else {
            state.domains.push(entry.clone());
        }
        Ok(entry)
    }

    async fn pin(&self, key: &str, route: Route) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        if let Some(existing) = state.domains.iter_mut().find(|item| item.key == key) {
            existing.route = route;
            existing.pinned = true;
            existing.source = RuleSource::Manual;
            existing.confidence = 1.0;
            existing.last_error = None;
            existing.last_error_at = None;
        } else {
            state.domains.push(DestinationRule {
                key: key.to_string(),
                kind: RuleKind::Domain,
                route,
                source: RuleSource::Manual,
                pinned: true,
                confidence: 1.0,
                last_error: None,
                last_error_at: None,
                updated_at: 1_790_650_000,
            });
        }
        Ok(())
    }

    async fn unpin(&self, key: &str) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        if let Some(existing) = state.domains.iter_mut().find(|item| item.key == key) {
            existing.pinned = false;
            Ok(())
        } else {
            Err(ClientError::rejected(format!("неизвестное направление {key}")))
        }
    }

    async fn remove_domain(&self, rule: &DestinationRule) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        state.domains.retain(|item| item.key != rule.key);
        Ok(())
    }

    async fn list_servers(&self) -> Result<Vec<ServerEntry>> {
        self.guard()?;
        let mut servers = self.state.borrow().servers.clone();
        servers.sort_by_key(|server| server.latency_ms.unwrap_or(u32::MAX));
        Ok(servers)
    }

    async fn select_server(&self, id: &str) -> Result<()> {
        if self.broken {
            return Err(ClientError::unavailable(
                "демон недоступен в демонстрационном режиме",
            ));
        }
        let mut state = self.state.borrow_mut();
        for server in &mut state.servers {
            server.selected = server.id == id;
        }
        state.status.server_group = Some("manual".to_string());
        Ok(())
    }

    async fn set_server_group(&self, group: &str) -> Result<()> {
        self.guard()?;
        self.state.borrow_mut().status.server_group = Some(group.to_string());
        Ok(())
    }

    async fn subscription(&self) -> Result<SubscriptionInfo> {
        self.guard()?;
        Ok(self.state.borrow().subscription.clone())
    }

    async fn refresh_subscription(&self) -> Result<SubscriptionInfo> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        state.subscription.updated_at = Some(1_790_651_000);
        state.subscription.used_bytes += 64 * 1024 * 1024;
        state.logs.insert(
            0,
            log(
                "12:05:00",
                LogLevel::Info,
                LogKind::Subscription,
                "Подписка обновлена",
                "42 сервера, счётчики трафика обновлены",
            ),
        );
        Ok(state.subscription.clone())
    }

    async fn ping_all_servers(&self) -> Result<()> {
        self.guard()?;
        Ok(())
    }

    async fn validate_subscription(
        &self,
        input: &str,
        _hwid: Option<&str>,
        _profile: Option<&str>,
        _user_agent: Option<&str>,
    ) -> Result<SubscriptionPreview> {
        self.guard()?;
        if input.trim().is_empty() {
            return Err(ClientError::rejected("введите ссылку или ключ"));
        }
        Ok(SubscriptionPreview {
            is_url: input.trim().starts_with("http"),
            url_masked: "https://example.com/***".to_string(),
            server_count: 5,
            protocols: vec!["vless".into(), "hysteria2".into()],
            used_bytes: 12 * 1024 * 1024 * 1024,
            total_bytes: 100 * 1024 * 1024 * 1024,
            expire_at: Some(1_800_000_000),
        })
    }

    async fn set_subscription(
        &self,
        input: &str,
        hwid: Option<&str>,
        profile: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<SubscriptionPreview> {
        let preview = self
            .validate_subscription(input, hwid, profile, user_agent)
            .await?;
        let mut state = self.state.borrow_mut();
        state.status.configured = true;
        state.status.connection = ConnectionState::Connected;
        if let Some(h) = hwid {
            state.settings.hwid = h.to_string();
        }
        if let Some(p) = profile {
            state.settings.subscription_profile = p.to_string();
        }
        if let Some(ua) = user_agent {
            state.settings.subscription_user_agent = ua.to_string();
        }
        state.settings.subscription_url_masked = preview.url_masked.clone();
        state.settings.subscription_url_set = preview.is_url;
        Ok(preview)
    }

    async fn clear_subscription(&self) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        state.status.configured = false;
        state.status.connection = ConnectionState::Unconfigured;
        state.settings.subscription_url_masked.clear();
        state.settings.subscription_url_set = false;
        Ok(())
    }

    async fn routing(&self) -> Result<RoutingSettings> {
        self.guard()?;
        Ok(self.state.borrow().routing.clone())
    }

    async fn update_routing(&self, settings: RoutingSettings) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        state.routing = settings;
        state.status.preset = state.routing.preset;
        state.status.ipv6_blocked = state.routing.ipv6_blocked;
        state.status.fail_open = state.routing.fail_open;
        Ok(())
    }

    async fn logs(&self) -> Result<Vec<LogEntry>> {
        self.guard()?;
        Ok(self.state.borrow().logs.clone())
    }

    async fn settings(&self) -> Result<AppSettings> {
        self.guard()?;
        Ok(self.state.borrow().settings.clone())
    }

    async fn save_settings(&self, settings: AppSettings) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        state.status.ipv6_blocked = settings.ipv6_blocked;
        state.status.fail_open = settings.fail_open;
        state.routing.ipv6_blocked = settings.ipv6_blocked;
        state.routing.fail_open = settings.fail_open;
        state.settings = settings;
        Ok(())
    }

    async fn connect(&self) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        state.status.connection = ConnectionState::Connected;
        state.status.server = Some("Германия — Франкфурт".to_string());
        state.status.server_group = Some("Автовыбор".to_string());
        state.status.latency_ms = Some(61);
        state.status.uptime_secs = Some(0);
        state.status.last_error = None;
        state.logs.insert(
            0,
            log(
                "12:05:10",
                LogLevel::Info,
                LogKind::Connection,
                "Туннель подключён",
                "Автовыбор выбрал Германия — Франкфурт (61 мс)",
            ),
        );
        Ok(())
    }

    async fn disconnect(&self) -> Result<()> {
        self.guard()?;
        let mut state = self.state.borrow_mut();
        state.status.connection = ConnectionState::Disconnected;
        state.status.server = None;
        state.status.server_group = None;
        state.status.latency_ms = None;
        state.status.uptime_secs = None;
        state.logs.insert(
            0,
            log(
                "12:05:12",
                LogLevel::Info,
                LogKind::Connection,
                "Туннель отключён",
                "прямые маршруты восстановлены",
            ),
        );
        Ok(())
    }

    async fn reload_core(&self) -> Result<()> {
        self.guard()?;
        Ok(())
    }

    async fn update_geodata(&self) -> Result<()> {
        self.guard()?;
        Ok(())
    }

    async fn export_rules(&self) -> Result<String> {
        self.guard()?;
        Ok(r#"{"version":1,"apps":[],"domains":[]}"#.to_string())
    }

    async fn import_rules(&self, _json: &str) -> Result<()> {
        self.guard()?;
        Ok(())
    }

    async fn diagnostics(&self) -> Result<String> {
        self.guard()?;
        Ok(r#"{"daemon_pkg_version":"0.1.0","configured":true,"mock":true}"#.to_string())
    }
}

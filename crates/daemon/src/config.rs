use std::path::PathBuf;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use vpnsplit_core::model::{AppScope, LearningMode, Route, RuntimeConfig, SubscriptionProfile};
use vpnsplit_core::paths::DaemonPaths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonConfig {
    pub subscription_url: String,
    #[serde(default)]
    pub subscription_profile: SubscriptionProfile,
    #[serde(default)]
    pub subscription_user_agent: String,
    #[serde(default = "default_refresh_hours")]
    pub subscription_refresh_hours: u64,
    pub hwid: String,
    pub mihomo_bin: PathBuf,
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub mixed_port: u16,
    pub api_port: u16,
    pub api_secret: String,
    pub tun_enable: bool,
    pub tun_device: String,
    pub app_scope: AppScope,
    pub default_route: Route,
    pub ru_direct: bool,
    pub learning: LearningMode,
    pub direct_dns: Vec<String>,
    pub proxy_dns: Vec<String>,
    pub geodata_mode: bool,
    #[serde(default = "default_true")]
    pub geodata_auto_update: bool,
    #[serde(default = "default_geodata_update_hours")]
    pub geodata_update_hours: u64,
    #[serde(default = "default_geoip_url")]
    pub geodata_geoip_url: String,
    #[serde(default = "default_geosite_url")]
    pub geodata_geosite_url: String,
    #[serde(default = "default_true")]
    pub ipv6_block: bool,
    #[serde(default = "default_management_bypass")]
    pub management_bypass: Vec<String>,
    #[serde(default = "default_true")]
    pub server_failover: bool,
    #[serde(default = "default_server_health_interval")]
    pub server_health_interval_secs: u64,
    #[serde(default = "default_server_failover_failures")]
    pub server_failover_failures: u32,
    #[serde(default = "default_server_manual_grace")]
    pub server_manual_grace_secs: i64,
    #[serde(default = "default_server_failover_cooldown")]
    pub server_failover_cooldown_secs: i64,
}

fn default_refresh_hours() -> u64 {
    6
}

fn default_geodata_update_hours() -> u64 {
    168
}

fn default_geoip_url() -> String {
    "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.dat".into()
}

fn default_geosite_url() -> String {
    "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geosite.dat".into()
}

fn default_true() -> bool {
    true
}

fn default_management_bypass() -> Vec<String> {
    vpnsplit_core::model::RuntimeConfig::default().management_bypass
}

fn default_server_health_interval() -> u64 {
    12
}

fn default_server_failover_failures() -> u32 {
    2
}

fn default_server_manual_grace() -> i64 {
    30
}

fn default_server_failover_cooldown() -> i64 {
    60
}

impl Default for DaemonConfig {
    fn default() -> Self {
        let paths = DaemonPaths::default();
        Self {
            subscription_url: String::new(),
            subscription_profile: SubscriptionProfile::Incy,
            subscription_user_agent: String::new(),
            subscription_refresh_hours: 6,
            hwid: String::new(),
            mihomo_bin: paths.mihomo_bin(),
            config_dir: paths.config_dir,
            state_dir: paths.state_dir,
            runtime_dir: paths.runtime_dir,
            mixed_port: 7890,
            api_port: 9090,
            api_secret: String::new(),
            tun_enable: true,
            tun_device: "vpnsplit0".into(),
            app_scope: AppScope::Include,
            default_route: Route::Proxy,
            ru_direct: true,
            learning: LearningMode::Normal,
            direct_dns: vec!["https://1.1.1.1/dns-query".into()],
            proxy_dns: vec!["https://1.1.1.1/dns-query".into()],
            geodata_mode: true,
            geodata_auto_update: true,
            geodata_update_hours: 168,
            geodata_geoip_url: default_geoip_url(),
            geodata_geosite_url: default_geosite_url(),
            ipv6_block: true,
            management_bypass: vpnsplit_core::model::RuntimeConfig::default().management_bypass,
            server_failover: true,
            server_health_interval_secs: 12,
            server_failover_failures: 2,
            server_manual_grace_secs: 30,
            server_failover_cooldown_secs: 60,
        }
    }
}

impl DaemonConfig {
    pub fn paths(&self) -> DaemonPaths {
        DaemonPaths::new(
            self.config_dir.clone(),
            self.state_dir.clone(),
            self.runtime_dir.clone(),
        )
    }

    pub fn runtime(&self) -> RuntimeConfig {
        RuntimeConfig {
            mixed_port: self.mixed_port,
            api_port: self.api_port,
            api_secret: self.api_secret.clone(),
            tun_device: self.tun_device.clone(),
            tun_enable: self.tun_enable,
            ipv6: false,
            direct_dns: self.direct_dns.clone(),
            proxy_dns: self.proxy_dns.clone(),
            geodata_mode: self.geodata_mode,
            management_bypass: self.management_bypass.clone(),
        }
    }

    pub fn mode(&self) -> vpnsplit_core::model::ModeSettings {
        vpnsplit_core::model::ModeSettings {
            app_scope: self.app_scope,
            default_route: self.default_route,
            ru_direct: self.ru_direct,
            learning: self.learning,
        }
    }

    pub fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read config {}", path.display()))?;
        Ok(toml::from_str(&text)?)
    }

    pub fn save(&self, path: &std::path::Path) -> anyhow::Result<()> {
        use std::io::Write;
        let text = toml::to_string_pretty(self)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)?
        };
        #[cfg(not(unix))]
        let mut file = std::fs::File::create(path)?;
        file.write_all(text.as_bytes())?;
        Ok(())
    }
}

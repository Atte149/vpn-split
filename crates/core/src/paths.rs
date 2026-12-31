use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct DaemonPaths {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

impl Default for DaemonPaths {
    fn default() -> Self {
        Self {
            config_dir: PathBuf::from("/etc/vpn-split"),
            state_dir: PathBuf::from("/var/lib/vpn-split"),
            runtime_dir: PathBuf::from("/run/vpn-split"),
        }
    }
}

impl DaemonPaths {
    pub fn new(
        config_dir: impl Into<PathBuf>,
        state_dir: impl Into<PathBuf>,
        runtime_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            config_dir: config_dir.into(),
            state_dir: state_dir.into(),
            runtime_dir: runtime_dir.into(),
        }
    }

    pub fn database(&self) -> PathBuf {
        self.state_dir.join("state.db")
    }

    pub fn device_id(&self) -> PathBuf {
        self.state_dir.join("device_id")
    }

    pub fn subscription_cache(&self) -> PathBuf {
        self.state_dir.join("subscription.cache")
    }

    pub fn subscription_info(&self) -> PathBuf {
        self.state_dir.join("subscription.json")
    }

    pub fn mihomo_home(&self) -> PathBuf {
        self.runtime_dir.join("mihomo")
    }

    pub fn control_socket(&self) -> PathBuf {
        self.runtime_dir.join("control.sock")
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.config_dir)?;
        std::fs::create_dir_all(&self.state_dir)?;
        std::fs::create_dir_all(&self.runtime_dir)?;
        std::fs::create_dir_all(self.mihomo_home())?;
        Ok(())
    }

    pub fn mihomo_config(&self) -> PathBuf {
        self.mihomo_home().join("config.yaml")
    }

    pub fn mihomo_bin(&self) -> PathBuf {
        Path::new("/usr/local/libexec/vpn-split/mihomo").to_path_buf()
    }
}

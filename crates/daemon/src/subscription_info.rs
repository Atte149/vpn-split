use std::path::Path;

use serde_json::json;
use vpnsplit_core::paths::DaemonPaths;
use vpnsplit_core::subscription::Subscription;

pub fn write(paths: &DaemonPaths, sub: &Subscription, url: &str) -> std::io::Result<()> {
    let payload = json!({
        "userinfo": sub.userinfo,
        "updated_at": chrono::Utc::now().timestamp(),
        "server_count": sub.servers.len(),
        "url_masked": mask_url(url),
    });
    let data = serde_json::to_vec_pretty(&payload)
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    std::fs::write(paths.subscription_info(), data)
}

pub fn read(path: &Path) -> Option<serde_json::Value> {
    let body = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&body).ok()
}

pub fn mask_url(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    match url.rfind('/') {
        Some(pos) => format!("{}***", &url[..=pos]),
        None => "***".to_string(),
    }
}

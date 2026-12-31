//! Starting the root service from the unprivileged UI.
//!
//! Normal startup uses systemd socket activation: the first control-socket
//! connection starts `vpn-split.service` without a polkit prompt. Inside a
//! Flatpak sandbox, `systemctl` is not accessible directly, so we surface a
//! clear instruction instead of a cryptic spawn error.

use std::path::Path;
use std::process::Command;

pub fn in_flatpak() -> bool {
    Path::new("/.flatpak-info").exists()
}

pub fn start_service() -> Result<(), String> {
    if in_flatpak() {
        return Err(
            "Демон vpn-split не запущен. Запустите на хосте: sudo systemctl start vpn-split.socket"
                .to_string(),
        );
    }
    let status = Command::new("systemctl")
        .args(["start", "vpn-split.service"])
        .status()
        .map_err(|err| format!("не удалось запустить systemctl: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("systemctl start завершился с кодом {status}"))
    }
}

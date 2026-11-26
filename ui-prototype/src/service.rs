//! Starting the root service from the unprivileged UI.
//!
//! Normal startup uses systemd socket activation: the first control-socket
//! connection starts `vpn-split.service` without a polkit prompt. This module
//! is the fallback for systems where the socket unit is not installed or the
//! service is stopped manually.

use std::process::Command;

pub fn start_service() -> Result<(), String> {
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


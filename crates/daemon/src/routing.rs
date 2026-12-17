//! Policy routing for locally generated traffic.
//!
//! mihomo's `auto-route` only captures sockets with an unspecified source
//! (`from 0.0.0.0`) and sockets bound to the TUN address (`from
//! 198.18.0.0/30`). Sockets bound to the LAN address escape the TUN and go
//! straight to the ISP. WebRTC (Discord voice in Vesktop) binds one UDP
//! socket per interface, so its ICE checks and DTLS handshake leak through
//! the LAN socket: the ISP throttles or drops UDP to Discord voice, the
//! connection stalls at "route lookup" or "DTLS", and which candidate pair
//! ICE picks decides whether a call works at all.
//!
//! These rules close the gap:
//!
//! - `uidrange 0-0` keeps every root process on table `main`. mihomo's own
//!   dials bind to the LAN address (`auto-detect-interface`), so without
//!   this guard they would be captured and loop back into the TUN.
//! - The source-range rules send locally generated traffic from LAN-bound
//!   sockets into table `2022` (the TUN) for non-LAN destinations.
//!
//! Neighbouring hosts stay directly reachable: LAN destinations have no
//! route in table `2022` (`route_exclude_address`) and mihomo's
//! `suppress_prefixlength` rule resolves them through table `main` first.

use std::process::{Command, Stdio};

/// Rules to add, in evaluation order. Keep priorities outside mihomo's
/// auto-route range (9000-9010) so mihomo restarts cannot delete them.
const RULES: &[&str] = &[
    "priority 8998 uidrange 0-0 lookup main",
    "priority 9100 from 192.168.0.0/16 iif lo lookup 2022",
    "priority 9101 from 10.0.0.0/8 iif lo lookup 2022",
    "priority 9102 from 172.16.0.0/12 iif lo lookup 2022",
];

/// Removes the routing rules on drop (normal shutdown, restart, panic).
pub struct RoutingGuard;

impl Drop for RoutingGuard {
    fn drop(&mut self) {
        remove_rules();
    }
}

/// Install the rules; a fresh install first removes leftovers so restarts
/// are idempotent.
///
/// Table `2022` only exists while mihomo runs and it is deleted when mihomo
/// stops, so wait for it to come back before adding rules that reference it
/// (`ip rule add ... lookup 2022` fails with "FIB table does not exist").
pub fn install_rules() -> anyhow::Result<RoutingGuard> {
    remove_rules();
    wait_for_table("2022")?;
    let mut added: Vec<&str> = Vec::new();
    for rule in RULES {
        let mut cmd = Command::new("ip");
        cmd.args(["rule", "add"]).args(rule.split_whitespace());
        match cmd.output() {
            Ok(output) if output.status.success() => added.push(rule),
            Ok(output) => {
                remove_rules();
                anyhow::bail!(
                    "ip rule add {rule}: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }
            Err(err) => {
                remove_rules();
                anyhow::bail!("ip rule add {rule}: {err}");
            }
        }
    }
    Ok(RoutingGuard)
}

/// Wait until the given routing table exists (mihomo creates it with the
/// TUN). Bails after ~30 seconds so a broken mihomo start cannot hang the
/// daemon forever.
fn wait_for_table(table: &str) -> anyhow::Result<()> {
    for _ in 0..120 {
        let status = Command::new("ip")
            .args(["route", "show", "table", table])
            .stderr(Stdio::null())
            .status();
        if matches!(status, Ok(s) if s.success()) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    anyhow::bail!("routing table {table} did not appear within 30s")
}

/// Best-effort removal; missing rules are not an error.
pub fn remove_rules() {
    for rule in RULES {
        let mut cmd = Command::new("ip");
        cmd.args(["rule", "del"]).args(rule.split_whitespace());
        let _ = cmd.stderr(Stdio::null()).status();
    }
}

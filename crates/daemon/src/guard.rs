use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{bail, Context};

const TABLE: &str = "vpn_split_guard";

/// Drop IPv6 traffic while the service is active. IPv6 is not tunneled yet;
/// loopback remains allowed. The table is separate from firewalld.
pub fn install_ipv6_block() -> anyhow::Result<Ipv6Guard> {
    let _ = remove_ipv6_block();
    let rules = r#"
table inet vpn_split_guard {
  chain output {
    type filter hook output priority 0; policy accept;
    ip6 daddr ::1 accept
    meta nfproto ipv6 drop
  }
  chain input {
    type filter hook input priority 0; policy accept;
    ip6 daddr ::1 accept
    meta nfproto ipv6 drop
  }
  chain forward {
    type filter hook forward priority 0; policy accept;
    meta nfproto ipv6 drop
  }
}
"#;
    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .context("spawn nft")?;
    child
        .stdin
        .as_mut()
        .context("nft stdin")?
        .write_all(rules.as_bytes())
        .context("write nft rules")?;
    let status = child.wait().context("wait nft")?;
    if !status.success() {
        bail!("nft exited with {status}");
    }
    Ok(Ipv6Guard)
}

/// Removes the IPv6 guard on drop (normal shutdown, config error, panic).
pub struct Ipv6Guard;

impl Drop for Ipv6Guard {
    fn drop(&mut self) {
        remove_ipv6_block();
    }
}

pub fn remove_ipv6_block() {
    let _ = Command::new("nft")
        .args(["delete", "table", "inet", TABLE])
        .stderr(Stdio::null())
        .status();
}

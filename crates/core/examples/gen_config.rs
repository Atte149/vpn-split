//! Dev helper: generate a config from a dummy server and print the paths.
//! Run: cargo run -p vpnsplit-core --example gen_config

use std::path::PathBuf;

use vpnsplit_core::mihomo::{build_config, write_all, MihomoPaths};
use vpnsplit_core::model::{
    ModeSettings, Protocol, RuntimeConfig, Security, Server, Transport,
};

fn main() -> anyhow::Result<()> {
    let home = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/vpnsplit-gen"));
    let paths = MihomoPaths::new(&home);

    let server = Server {
        id: "srv-01".into(),
        display_name: "Dummy".into(),
        protocol: Protocol::Hysteria2,
        host: "example.com".into(),
        port: 443,
        secret: "dummy-secret".into(),
        transport: Transport::Tcp,
        security: Security::Tls,
        sni: Some("example.com".into()),
        alpn: vec!["h3".into()],
        fingerprint: None,
        flow: None,
        reality_public_key: None,
        reality_short_id: None,
        xhttp: None,
        udp: true,
        fragment: None,
    };

    let mut mode = ModeSettings::default();
    mode.ru_direct = std::env::var("VPNSPLIT_RU_DIRECT").is_ok();
    let mut runtime = RuntimeConfig::default();
    runtime.geodata_mode = std::env::var("VPNSPLIT_GEODATA").is_ok();
    runtime.api_secret = "dev-secret".into();

    let config = build_config(&[server.clone()], &[], &[], &mode, &runtime)?;
    write_all(&paths, &config, &[server], &[], &[])?;
    println!("{}", paths.config.display());
    println!("{}", paths.servers.display());
    Ok(())
}

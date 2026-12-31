//! Dev helper: generate a config from a dummy server and print the paths.
//! Run: cargo run -p vpnsplit-core --example gen_config

use std::path::PathBuf;

use vpnsplit_core::mihomo::{build_config, write_all, MihomoPaths};
use vpnsplit_core::model::{ModeSettings, Protocol, RuntimeConfig, Security, Server, Transport};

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
        cipher: None,
        alter_id: None,
        ws_path: None,
        ws_host: None,
        grpc_service: None,
        skip_cert_verify: false,
    };

    let mode = ModeSettings {
        ru_direct: std::env::var("VPNSPLIT_RU_DIRECT").is_ok(),
        ..ModeSettings::default()
    };
    let runtime = RuntimeConfig {
        geodata_mode: std::env::var("VPNSPLIT_GEODATA").is_ok(),
        api_secret: "dev-secret".into(),
        ..RuntimeConfig::default()
    };

    let config = build_config(std::slice::from_ref(&server), &[], &[], &mode, &runtime)?;
    write_all(&paths, &config, std::slice::from_ref(&server), &[], &[])?;
    println!("{}", paths.config.display());
    println!("{}", paths.servers.display());
    Ok(())
}

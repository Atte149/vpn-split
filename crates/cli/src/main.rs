use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};

use vpnsplit_core::antigravity::{
    self, ANTIGRAVITY_APP_ID, ANTIGRAVITY_APP_NAME, ANTIGRAVITY_GATE_DOMAINS,
    ANTIGRAVITY_GUI_APP_ID, ANTIGRAVITY_GUI_APP_NAME, ANTIGRAVITY_H2_KEEPALIVE_APP_ID,
    ANTIGRAVITY_H2_KEEPALIVE_APP_NAME,
};
use vpnsplit_core::model::AppRule;
use vpnsplit_core::paths::DaemonPaths;
use vpnsplit_core::subscription::{self, SubscriptionHeaders};

#[derive(Parser)]
#[command(name = "vpnctl", version, about = "vpn-split control CLI")]
struct Cli {
    /// Control socket used by vpnsplitd.
    #[arg(
        long,
        global = true,
        env = "VPNSPLIT_SOCKET",
        default_value = "/run/vpn-split/control.sock"
    )]
    socket: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Fetch and print a subscription summary.
    Sub {
        #[command(subcommand)]
        command: SubCommand,
    },
    /// Show tunnel status from vpnsplitd.
    Status,
    /// Show why a destination is routed the way it is.
    Why {
        key: String,
    },
    /// Manage the app include-list.
    Apps {
        #[command(subcommand)]
        command: AppsCommand,
    },
    /// Manage pinned destinations.
    Domains {
        #[command(subcommand)]
        command: DomainsCommand,
    },
    /// Inspect and reset automatically learned rules.
    Learned {
        #[command(subcommand)]
        command: LearnedCommand,
    },
    /// Pin a destination to direct/proxy.
    Pin {
        key: String,
        #[arg(value_parser = ["direct", "proxy"])]
        route: String,
    },
    /// Remove a manual pin.
    Unpin {
        key: String,
    },
    /// Logical tunnel connect/disconnect (does not stop the daemon).
    Connect,
    Disconnect,
    /// Rebuild config, validate, and hot-reload mihomo inside vpnsplitd.
    Reload,
    /// Manage GeoData files (geoip.dat / geosite.dat).
    Geodata {
        #[command(subcommand)]
        command: GeodataCommand,
    },
    /// Print sanitized diagnostics JSON (secrets redacted).
    Diagnostics,
    /// Read the mihomo log tail.
    Logs {
        #[arg(long, default_value_t = 100)]
        lines: usize,
    },
    /// Manage native Antigravity Unlocker integration via vpn-split.
    Antigravity {
        #[command(subcommand)]
        command: AntigravityCommand,
    },
}

#[derive(Subcommand)]
enum AntigravityCommand {
    /// Show Antigravity binary patch state, vpn-split routing, and gate logs.
    Status {
        #[arg(long, default_value_t = 25)]
        lines: usize,
    },
    /// Patch Antigravity binaries/IDE, clear AG_LS_PROXY, and bind gate routing to VPN.
    Patch {
        #[arg(long)]
        no_routing: bool,
    },
    /// Revert Antigravity binary/IDE patches.
    Unpatch,
    /// Show parsed gate log events (ResponseID / 400 refusals).
    Logs {
        #[arg(long, default_value_t = 30)]
        lines: usize,
    },
}

#[derive(Subcommand)]
enum GeodataCommand {
    /// Download updated geoip.dat and geosite.dat and reload mihomo.
    Update,
}

#[derive(Subcommand)]
enum SubCommand {
    Fetch {
        #[arg(long, env = "VPNSPLIT_SUB_URL")]
        url: String,
        #[arg(long, env = "VPNSPLIT_HWID", default_value = "")]
        hwid: String,
        #[arg(long, value_parser = ["incy", "happ", "custom"], default_value = "incy")]
        profile: String,
        #[arg(long, default_value = "")]
        user_agent: String,
    },
    /// Validate a subscription URL, proxy URI(s), or Clash YAML without saving.
    Validate {
        input: String,
        #[arg(long)]
        hwid: Option<String>,
        #[arg(long, value_parser = ["incy", "happ", "custom"])]
        profile: Option<String>,
        #[arg(long)]
        user_agent: Option<String>,
    },
    /// Save a subscription URL, proxy URI(s), or Clash YAML and hot-reload mihomo.
    Set {
        input: String,
        #[arg(long)]
        hwid: Option<String>,
        #[arg(long, value_parser = ["incy", "happ", "custom"])]
        profile: Option<String>,
        #[arg(long)]
        user_agent: Option<String>,
    },
    /// Clear the configured subscription and stop the tunnel.
    Clear,
}

#[derive(Subcommand)]
enum AppsCommand {
    Add {
        #[arg(long)]
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long = "process")]
        process_names: Vec<String>,
        #[arg(long = "path-regex")]
        path_regex: Vec<String>,
    },
    AddTelegram,
    List,
}

#[derive(Subcommand)]
enum DomainsCommand {
    List,
    Add {
        key: String,
        #[arg(long, value_parser = ["direct", "proxy"], default_value = "proxy")]
        route: String,
    },
    AddMany {
        /// Values separated by commas, spaces or newlines.
        #[arg(required = true)]
        keys: Vec<String>,
        #[arg(long, value_parser = ["direct", "proxy"], default_value = "proxy")]
        route: String,
    },
    Delete {
        key: String,
    },
    ResetLearned,
}

#[derive(Subcommand)]
enum LearnedCommand {
    List,
    History {
        #[arg(default_value = "")]
        key: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    ResetAll,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let socket = cli.socket;
    match cli.command {
        Command::Sub { command } => match command {
            SubCommand::Fetch {
                url,
                hwid,
                profile,
                user_agent,
            } => {
                let profile = vpnsplit_core::model::SubscriptionProfile::from_str_lossy(&profile);
                let custom_ua = (!user_agent.trim().is_empty()).then_some(user_agent.as_str());
                let headers = SubscriptionHeaders::for_profile(profile, hwid, custom_ua);
                let sub = subscription::fetch(&url, &headers)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "servers": sub.servers.iter().map(|s| json!({
                            "id": s.id,
                            "name": s.display_name,
                            "protocol": s.protocol.to_string(),
                            "network": format!("{:?}", s.transport),
                            "security": format!("{:?}", s.security),
                            "host": s.host,
                            "port": s.port,
                        })).collect::<Vec<_>>(),
                        "userinfo": sub.userinfo,
                    }))?
                );
            }
            SubCommand::Validate {
                input,
                hwid,
                profile,
                user_agent,
            } => print(&call(
                &socket,
                json!({
                    "cmd": "subscription_validate",
                    "input": input,
                    "hwid": hwid,
                    "profile": profile,
                    "user_agent": user_agent,
                }),
            )?),
            SubCommand::Set {
                input,
                hwid,
                profile,
                user_agent,
            } => print(&call(
                &socket,
                json!({
                    "cmd": "subscription_set",
                    "input": input,
                    "hwid": hwid,
                    "profile": profile,
                    "user_agent": user_agent,
                }),
            )?),
            SubCommand::Clear => print(&call(&socket, json!({ "cmd": "subscription_clear" }))?),
        },
        Command::Status => print(&call(&socket, json!({ "cmd": "ui_status" }))?),
        Command::Why { key } => print(&call(&socket, json!({ "cmd": "why", "key": key }))?),
        Command::Apps { command } => match command {
            AppsCommand::Add {
                id,
                name,
                process_names,
                path_regex,
            } => print(&call(
                &socket,
                json!({
                    "cmd": "apps_add",
                    "id": id,
                    "name": name,
                    "process_names": process_names,
                    "process_path_regex": path_regex,
                }),
            )?),
            AppsCommand::AddTelegram => {
                let app = AppRule::flatpak_telegram();
                print(&call(
                    &socket,
                    json!({
                        "cmd": "apps_add",
                        "id": app.id,
                        "name": app.display_name,
                        "process_names": app.process_names,
                        "process_path_regex": app.process_path_regex,
                    }),
                )?)
            }
            AppsCommand::List => print(&call(&socket, json!({ "cmd": "apps_list" }))?),
        },
        Command::Domains { command } => match command {
            DomainsCommand::List => print(&call(&socket, json!({ "cmd": "domains_list" }))?),
            DomainsCommand::Add { key, route } => print(&call(
                &socket,
                json!({ "cmd": "domains_add", "key": key, "route": route, "pinned": true }),
            )?),
            DomainsCommand::AddMany { keys, route } => {
                let keys = split_keys(&keys);
                print(&call(
                    &socket,
                    json!({ "cmd": "domains_add_many", "keys": keys, "route": route, "pinned": true }),
                )?)
            }
            DomainsCommand::Delete { key } => print(&call(
                &socket,
                json!({ "cmd": "domains_delete", "key": key }),
            )?),
            DomainsCommand::ResetLearned => {
                print(&call(&socket, json!({ "cmd": "learned_reset_all" }))?)
            }
        },
        Command::Learned { command } => match command {
            LearnedCommand::List => print(&call(&socket, json!({ "cmd": "learned_list" }))?),
            LearnedCommand::History { key, limit } => {
                let mut request = json!({ "cmd": "learned_history", "limit": limit });
                if !key.is_empty() {
                    request["key"] = Value::String(key);
                }
                print(&call(&socket, request)?)
            }
            LearnedCommand::ResetAll => {
                print(&call(&socket, json!({ "cmd": "learned_reset_all" }))?)
            }
        },
        Command::Pin { key, route } => print(&call(
            &socket,
            json!({ "cmd": "pin", "key": key, "route": route }),
        )?),
        Command::Unpin { key } => print(&call(&socket, json!({ "cmd": "unpin", "key": key }))?),
        Command::Connect => print(&call(&socket, json!({ "cmd": "connect" }))?),
        Command::Disconnect => print(&call(&socket, json!({ "cmd": "disconnect" }))?),
        Command::Reload => print(&call(&socket, json!({ "cmd": "reload" }))?),
        Command::Geodata { command } => match command {
            GeodataCommand::Update => print(&call(&socket, json!({ "cmd": "geodata_update" }))?),
        },
        Command::Diagnostics => print(&call(&socket, json!({ "cmd": "diagnostics" }))?),
        Command::Logs { lines } => print(&call(
            &socket,
            json!({ "cmd": "logs_tail", "lines": lines }),
        )?),
        Command::Antigravity { command } => handle_antigravity(&socket, command)?,
    }
    Ok(())
}

fn handle_antigravity(socket: &Path, command: AntigravityCommand) -> anyhow::Result<()> {
    match command {
        AntigravityCommand::Status { lines } => {
            let status = antigravity::collect_status(lines);
            let routing = inspect_daemon_antigravity_routing(socket);
            print(&json!({
                "status": status,
                "routing": routing,
            }));
        }
        AntigravityCommand::Patch { no_routing } => {
            let targets = antigravity::discover_targets();
            let mut outcomes = Vec::new();
            for (path, kind) in targets {
                match antigravity::patch_target(&path, kind) {
                    Ok(out) => outcomes.push(json!(out)),
                    Err(err) => outcomes.push(json!({
                        "target": path.display().to_string(),
                        "changed": false,
                        "error": err,
                    })),
                }
            }
            let env_cleaned = antigravity::cleanup_legacy_environment();
            let hosts_cleanup = call(socket, json!({ "cmd": "antigravity_cleanup_hosts" }))
                .unwrap_or_else(|err| {
                    json!({
                        "path": "/etc/hosts",
                        "changed": false,
                        "removed_lines": 0,
                        "backup": null,
                        "error": err.to_string(),
                    })
                });
            let routing = if no_routing {
                json!({ "synced": false, "skipped": true })
            } else {
                sync_daemon_antigravity_routing(socket)
            };
            print(&json!({
                "outcomes": outcomes,
                "legacy_env_cleaned": env_cleaned,
                "hosts_cleanup": hosts_cleanup,
                "routing": routing,
                "status": antigravity::collect_status(15),
            }));
        }
        AntigravityCommand::Unpatch => {
            let targets = antigravity::discover_targets();
            let mut outcomes = Vec::new();
            for (path, kind) in targets {
                match antigravity::unpatch_target(&path, kind) {
                    Ok(out) => outcomes.push(json!(out)),
                    Err(err) => outcomes.push(json!({
                        "target": path.display().to_string(),
                        "changed": false,
                        "error": err,
                    })),
                }
            }
            print(&json!({
                "outcomes": outcomes,
                "status": antigravity::collect_status(10),
            }));
        }
        AntigravityCommand::Logs { lines } => {
            let gate = antigravity::inspect_gate_logs(lines);
            print(&json!(gate));
        }
    }
    Ok(())
}

fn app_is_enabled(apps_data: &Value, id: &str) -> bool {
    apps_data
        .get("apps")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
        })
        .and_then(|a| a.get("enabled").and_then(Value::as_bool))
        .unwrap_or(false)
}

fn inspect_daemon_antigravity_routing(socket: &Path) -> Value {
    let Ok(apps_data) = call(socket, json!({ "cmd": "apps_list" })) else {
        return json!({ "daemon_reachable": false, "app_enabled": false, "domains_pinned": false });
    };
    let cli_enabled = app_is_enabled(&apps_data, ANTIGRAVITY_APP_ID);
    let gui_installed = antigravity::gui_install_present();
    let gui_enabled = !gui_installed || app_is_enabled(&apps_data, ANTIGRAVITY_GUI_APP_ID);

    let domains_pinned = call(socket, json!({ "cmd": "domains_list" }))
        .ok()
        .and_then(|d| {
            d.get("domains").and_then(Value::as_array).map(|arr| {
                ANTIGRAVITY_GATE_DOMAINS.iter().all(|needle| {
                    arr.iter().any(|item| {
                        item.get("key").and_then(Value::as_str) == Some(*needle)
                            && item.get("route").and_then(Value::as_str) == Some("proxy")
                    })
                })
            })
        })
        .unwrap_or(false);

    json!({
        "daemon_reachable": true,
        "app_enabled": cli_enabled && gui_enabled,
        "cli_app_enabled": cli_enabled,
        "gui_install_present": gui_installed,
        "gui_app_enabled": gui_enabled,
        "domains_pinned": domains_pinned,
    })
}

fn ensure_app_rule(
    socket: &Path,
    id: &str,
    name: &str,
    process_names: &[&str],
    path_regexes: Vec<String>,
) -> anyhow::Result<()> {
    // `apps_add` upserts: this also refreshes process names/path regexes when
    // an older rule was created by a previous build.
    call(
        socket,
        json!({
            "cmd": "apps_add",
            "id": id,
            "name": name,
            "process_names": process_names,
            "process_path_regex": path_regexes,
        }),
    )?;
    Ok(())
}

fn sync_daemon_antigravity_routing(socket: &Path) -> Value {
    let mut app_errors = Vec::new();
    if let Err(err) = ensure_app_rule(
        socket,
        ANTIGRAVITY_APP_ID,
        ANTIGRAVITY_APP_NAME,
        &["agy"],
        vec![antigravity::default_agy_path_regex()],
    ) {
        app_errors.push(err.to_string());
    }
    if antigravity::gui_install_present() {
        if let Err(err) = ensure_app_rule(
            socket,
            ANTIGRAVITY_GUI_APP_ID,
            ANTIGRAVITY_GUI_APP_NAME,
            &["antigravity-app"],
            antigravity::default_gui_path_regexes(),
        ) {
            app_errors.push(err.to_string());
        }
    }
    if antigravity::keepalive_install_present() {
        if let Err(err) = ensure_app_rule(
            socket,
            ANTIGRAVITY_H2_KEEPALIVE_APP_ID,
            ANTIGRAVITY_H2_KEEPALIVE_APP_NAME,
            &[],
            vec![antigravity::default_keepalive_path_regex()],
        ) {
            app_errors.push(err.to_string());
        }
    }

    let domains_res = call(
        socket,
        json!({
            "cmd": "domains_add_many",
            "keys": ANTIGRAVITY_GATE_DOMAINS,
            "route": "proxy",
            "pinned": true,
        }),
    );

    json!({
        "synced": app_errors.is_empty() && domains_res.is_ok(),
        "app_errors": app_errors,
        "domains_error": domains_res.err().map(|e| e.to_string()),
    })
}

fn split_keys(values: &[String]) -> Vec<String> {
    values
        .iter()
        .flat_map(|value| value.split([',', ';', '\n', '\r', '\t', ' ']))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn call(socket: &Path, command: Value) -> anyhow::Result<Value> {
    let mut stream = UnixStream::connect(socket).with_context(|| {
        format!(
            "cannot connect to {} (is vpn-split.service installed?)",
            socket.display()
        )
    })?;
    let mut request = serde_json::to_vec(&command)?;
    request.push(b'\n');
    stream.write_all(&request)?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if line.trim().is_empty() {
        bail!("daemon closed the connection without a response");
    }
    let value: Value = serde_json::from_str(&line)?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        bail!(
            "{}",
            value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("daemon returned an error")
        );
    }
    Ok(value.get("data").cloned().unwrap_or(Value::Null))
}

fn print(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}

#[allow(dead_code)]
fn default_socket() -> PathBuf {
    DaemonPaths::default().control_socket()
}

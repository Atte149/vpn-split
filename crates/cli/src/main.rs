use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};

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
    Why { key: String },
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
    Unpin { key: String },
    /// Logical tunnel connect/disconnect (does not stop the daemon).
    Connect,
    Disconnect,
    /// Read the mihomo log tail.
    Logs {
        #[arg(long, default_value_t = 100)]
        lines: usize,
    },
}

#[derive(Subcommand)]
enum SubCommand {
    Fetch {
        #[arg(long, env = "VPNSPLIT_SUB_URL")]
        url: String,
        #[arg(long, env = "VPNSPLIT_HWID", default_value = "")]
        hwid: String,
    },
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
    Delete { key: String },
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
            SubCommand::Fetch { url, hwid } => {
                let headers = SubscriptionHeaders {
                    hwid,
                    ..SubscriptionHeaders::default()
                };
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
            DomainsCommand::Delete { key } => {
                print(&call(&socket, json!({ "cmd": "domains_delete", "key": key }))?)
            }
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
        Command::Logs { lines } => print(&call(
            &socket,
            json!({ "cmd": "logs_tail", "lines": lines }),
        )?),
    }
    Ok(())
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

//! Core logic for vpn-split: models, subscription parsing, mihomo config
//! generation, and the learning policy.

pub mod antigravity;
pub mod apps;
pub mod learning;
pub mod mihomo;
pub mod model;
pub mod paths;
pub mod rules;
pub mod subscription;
pub mod uri;

pub use model::*;

/// Domains that must always bypass the proxy.
///
/// This is a hard safety rule: the agent's inference/control channel must not
/// depend on the tunnel. It is emitted before every other rule by the config
/// generator.
pub const MANAGEMENT_DIRECT_DOMAINS: &[&str] = &["deepseek.com", "deepseek.ai"];

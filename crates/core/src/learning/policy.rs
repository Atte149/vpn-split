use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::learning::event::ErrorClass;
use crate::model::{LearnedRule, LearningMode, Route, RuleSource};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyConfig {
    pub mode: LearningMode,
    /// Normal destinations need this many failures inside the window.
    pub normal_failure_threshold: usize,
    pub normal_window_secs: i64,
    /// RU destinations are more conservative: N failures in a longer window.
    pub ru_failure_threshold: usize,
    pub ru_window_secs: i64,
    /// If a destination switches more than this in the window, freeze it.
    pub flap_threshold: usize,
    pub flap_window_secs: i64,
    /// Do not probe the same destination more often than this.
    pub probe_cooldown_secs: i64,
    /// A frozen destination gets another chance after this long.
    pub freeze_secs: i64,
    /// Consecutive failed probes before a destination is frozen.
    pub max_probe_failures: u32,
    /// After a proxy-hop failure, ignore destination decisions for this long.
    pub server_unhealthy_secs: i64,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            mode: LearningMode::Normal,
            normal_failure_threshold: 1,
            normal_window_secs: 5 * 60,
            ru_failure_threshold: 2,
            ru_window_secs: 30 * 60,
            flap_threshold: 3,
            flap_window_secs: 24 * 60 * 60,
            probe_cooldown_secs: 60,
            freeze_secs: 2 * 60 * 60,
            max_probe_failures: 1,
            server_unhealthy_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Nothing to do.
    None,
    /// Proxy-hop failure: do not touch destination routing; check servers.
    ServerHealth,
    /// Ask the worker to verify the alternative route before persisting.
    Probe { from: Route, to: Route },
    /// Probe succeeded; the caller may persist the learned rule.
    Persist { route: Route },
    /// Too many switches or failed probes; stop automatic switching.
    Freeze { until: i64 },
}

#[derive(Debug, Clone)]
pub struct DestState {
    pub current: Route,
    pub pinned: bool,
    pub manual: bool,
    pub frozen_until: Option<i64>,
    pub failures: VecDeque<i64>,
    pub switches: VecDeque<i64>,
    pub last_probe_at: Option<i64>,
    pub probe_failures: u32,
}

impl DestState {
    pub fn new(current: Route) -> Self {
        Self {
            current,
            pinned: false,
            manual: false,
            frozen_until: None,
            failures: VecDeque::new(),
            switches: VecDeque::new(),
            last_probe_at: None,
            probe_failures: 0,
        }
    }

    pub fn is_frozen(&self, now: i64) -> bool {
        self.frozen_until.map(|until| now < until).unwrap_or(false)
    }
}

#[derive(Debug, Default)]
pub struct LearningPolicy {
    pub config: PolicyConfig,
    states: HashMap<String, DestState>,
    /// While a proxy server is failing, destination failures are collateral.
    server_unhealthy_until: i64,
}

impl LearningPolicy {
    pub fn new(config: PolicyConfig) -> Self {
        Self {
            config,
            states: HashMap::new(),
            server_unhealthy_until: 0,
        }
    }

    pub fn state(&self, key: &str) -> Option<&DestState> {
        self.states.get(key)
    }

    pub fn remove(&mut self, key: &str) {
        self.states.remove(key);
    }

    /// Drop every automatic state, preserving manual/pinned rules.
    pub fn reset_learned_states(&mut self) {
        self.states.retain(|_, state| state.manual || state.pinned);
        self.server_unhealthy_until = 0;
    }

    pub fn ensure(&mut self, key: &str, current: Route) -> &mut DestState {
        self.states
            .entry(key.to_string())
            .or_insert_with(|| DestState::new(current))
    }

    /// Restore the policy from the database. This is what makes pinned rules
    /// survive a daemon restart.
    pub fn seed_rules(&mut self, rules: &[LearnedRule]) {
        for rule in rules {
            let entry = self.ensure(&rule.key, rule.route);
            entry.current = rule.route;
            entry.pinned = rule.pinned;
            entry.manual = rule.source == RuleSource::Manual;
            if entry.pinned || entry.manual {
                entry.failures.clear();
                entry.switches.clear();
                entry.frozen_until = None;
            }
        }
    }

    pub fn seed_switch(&mut self, key: &str, ts: i64) {
        let window = self.config.flap_window_secs;
        let entry = self.ensure(key, Route::Direct);
        entry.switches.push_back(ts);
        prune(&mut entry.switches, ts, window);
    }

    pub fn seed_failure(&mut self, key: &str, ts: i64) {
        let window = self.config.ru_window_secs;
        let entry = self.ensure(key, Route::Direct);
        entry.failures.push_back(ts);
        prune(&mut entry.failures, ts, window);
    }

    /// Restore an active cooldown from persisted history on daemon startup.
    pub fn seed_freeze(&mut self, key: &str, until: i64, now: i64) {
        if until <= now {
            return;
        }
        let entry = self.ensure(key, Route::Direct);
        if entry.pinned || entry.manual {
            return;
        }
        entry.frozen_until = Some(
            entry
                .frozen_until
                .map(|prev| prev.max(until))
                .unwrap_or(until),
        );
    }

    pub fn pin(&mut self, key: &str, route: Route) {
        let state = self.ensure(key, route);
        state.pinned = true;
        state.manual = true;
        state.current = route;
        state.failures.clear();
        state.switches.clear();
        state.frozen_until = None;
        state.probe_failures = 0;
    }

    pub fn unpin(&mut self, key: &str) {
        if let Some(state) = self.states.get_mut(key) {
            state.pinned = false;
        }
    }

    pub fn on_success(&mut self, key: &str, current: Route, now: i64) {
        let state = self.ensure(key, current);
        state.failures.clear();
        state.probe_failures = 0;
        state.current = current;
        if let Some(until) = state.frozen_until {
            if now >= until {
                state.frozen_until = None;
            }
        }
    }

    pub fn is_frozen(&self, key: &str, now: i64) -> bool {
        self.states
            .get(key)
            .map(|state| state.is_frozen(now))
            .unwrap_or(false)
    }

    pub fn switches_24h(&self, key: &str, now: i64) -> usize {
        self.states
            .get(key)
            .map(|state| {
                state
                    .switches
                    .iter()
                    .filter(|ts| now - **ts <= self.config.flap_window_secs)
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn server_unhealthy(&self, now: i64) -> bool {
        now < self.server_unhealthy_until
    }

    /// First/second failure for a normal destination -> ask for a probe.
    /// Proxy-hop failures never change destination routing.
    pub fn on_failure(
        &mut self,
        key: &str,
        current: Route,
        is_ru: bool,
        class: ErrorClass,
        now: i64,
    ) -> Action {
        if self.config.mode == LearningMode::Off {
            return Action::None;
        }
        if class == ErrorClass::ProxyHop {
            self.server_unhealthy_until = now + self.config.server_unhealthy_secs;
            return Action::ServerHealth;
        }
        if now < self.server_unhealthy_until {
            return Action::None;
        }

        let config = self.config.clone();
        let state = self.ensure(key, current);
        // The log line is the ground truth for the route currently in use.
        state.current = current;
        if state.pinned || state.manual || state.is_frozen(now) {
            return Action::None;
        }
        state.failures.push_back(now);
        let window = if is_ru {
            config.ru_window_secs
        } else {
            config.normal_window_secs
        };
        prune(&mut state.failures, now, window);

        let threshold = if is_ru {
            config.ru_failure_threshold
        } else if config.mode == LearningMode::Aggressive {
            1
        } else {
            config.normal_failure_threshold
        };
        if state.failures.len() < threshold {
            return Action::None;
        }

        if let Some(last) = state.last_probe_at {
            if now - last < config.probe_cooldown_secs {
                return Action::None;
            }
        }
        let target = current.opposite();
        state.last_probe_at = Some(now);
        Action::Probe {
            from: current,
            to: target,
        }
    }

    /// Suspect DPI/SNI block (stalled TLS ClientHello or instant RST) on either
    /// Direct or Proxy. Trigger an immediate paired probe respecting guards.
    pub fn on_dpi_suspect(&mut self, key: &str, current: Route, is_ru: bool, now: i64) -> Action {
        self.on_failure(key, current, is_ru, ErrorClass::Tls, now)
    }

    /// Resolve a probe. The route is only persisted after a successful probe.
    pub fn on_probe_result(
        &mut self,
        key: &str,
        from: Route,
        to: Route,
        success: bool,
        now: i64,
    ) -> Action {
        let config = self.config.clone();
        let state = self.ensure(key, from);
        if state.pinned || state.manual || state.is_frozen(now) || state.current != from {
            return Action::None;
        }
        state.last_probe_at = Some(now);

        if !success {
            state.probe_failures = state.probe_failures.saturating_add(1);
            if state.probe_failures >= config.max_probe_failures {
                let until = now + config.freeze_secs;
                state.frozen_until = Some(until);
                state.failures.clear();
                return Action::Freeze { until };
            }
            return Action::None;
        }

        state.current = to;
        state.failures.clear();
        state.probe_failures = 0;
        state.switches.push_back(now);
        let window = config.flap_window_secs;
        prune(&mut state.switches, now, window);
        // When falling back from Proxy to Direct, hold a 2-hour cooldown so the
        // domain stays on Direct and does not bounce right back into the tunnel.
        if from == Route::Proxy && to == Route::Direct {
            state.frozen_until = Some(now + config.freeze_secs);
            return Action::Persist { route: to };
        }
        if state.switches.len() > config.flap_threshold {
            let until = now + config.freeze_secs;
            state.frozen_until = Some(until);
            return Action::Freeze { until };
        }
        Action::Persist { route: to }
    }
}

fn prune(queue: &mut VecDeque<i64>, now: i64, window_secs: i64) {
    while let Some(front) = queue.front() {
        if now - *front > window_secs {
            queue.pop_front();
        } else {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> LearningPolicy {
        LearningPolicy::new(PolicyConfig::default())
    }

    #[test]
    fn normal_triggers_probe_on_first_failure() {
        let mut policy = policy();
        assert_eq!(
            policy.on_failure("example.com", Route::Proxy, false, ErrorClass::Timeout, 0),
            Action::Probe {
                from: Route::Proxy,
                to: Route::Direct
            }
        );
    }

    #[test]
    fn ru_can_return_from_proxy_to_direct() {
        let mut policy = policy();
        assert_eq!(
            policy.on_failure("bank.ru", Route::Proxy, true, ErrorClass::Timeout, 0),
            Action::None
        );
        assert_eq!(
            policy.on_failure("bank.ru", Route::Proxy, true, ErrorClass::Timeout, 10),
            Action::Probe {
                from: Route::Proxy,
                to: Route::Direct
            }
        );
    }

    #[test]
    fn aggressive_needs_one_failure() {
        let mut policy = LearningPolicy::new(PolicyConfig {
            mode: LearningMode::Aggressive,
            ..PolicyConfig::default()
        });
        assert_eq!(
            policy.on_failure("example.com", Route::Proxy, false, ErrorClass::Refused, 0),
            Action::Probe {
                from: Route::Proxy,
                to: Route::Direct
            }
        );
    }

    #[test]
    fn proxy_hop_does_not_change_destination() {
        let mut policy = policy();
        let action = policy.on_failure("example.com", Route::Proxy, false, ErrorClass::ProxyHop, 0);
        assert_eq!(action, Action::ServerHealth);
        assert!(policy.server_unhealthy(1));
        // Collateral failures during the unhealthy window are ignored.
        assert_eq!(
            policy.on_failure("other.com", Route::Proxy, false, ErrorClass::Timeout, 5),
            Action::None
        );
    }

    #[test]
    fn probe_success_persists_and_records_switch() {
        let mut policy = policy();
        policy.on_failure("example.com", Route::Proxy, false, ErrorClass::Refused, 0);
        policy.on_failure("example.com", Route::Proxy, false, ErrorClass::Refused, 10);
        assert_eq!(
            policy.on_probe_result("example.com", Route::Proxy, Route::Direct, true, 20),
            Action::Persist {
                route: Route::Direct
            }
        );
        assert_eq!(policy.state("example.com").unwrap().current, Route::Direct);
        assert_eq!(policy.switches_24h("example.com", 20), 1);
    }

    #[test]
    fn probe_failure_freezes_for_two_hours() {
        let mut policy = policy();
        policy.on_failure("example.com", Route::Direct, false, ErrorClass::Refused, 0);
        let action = policy.on_probe_result("example.com", Route::Direct, Route::Proxy, false, 10);
        assert_eq!(
            action,
            Action::Freeze {
                until: 10 + 2 * 60 * 60
            }
        );
        assert_eq!(policy.state("example.com").unwrap().current, Route::Direct);
        assert!(policy.is_frozen("example.com", 11));
        assert!(!policy.is_frozen("example.com", 10 + 2 * 60 * 60 + 1));
    }

    #[test]
    fn proxy_to_direct_sets_two_hour_cooldown() {
        let mut policy = policy();
        assert_eq!(
            policy.on_dpi_suspect("site.example", Route::Proxy, false, 100),
            Action::Probe {
                from: Route::Proxy,
                to: Route::Direct
            }
        );
        assert_eq!(
            policy.on_probe_result("site.example", Route::Proxy, Route::Direct, true, 105),
            Action::Persist {
                route: Route::Direct
            }
        );
        assert!(policy.is_frozen("site.example", 106));
        assert!(!policy.is_frozen("site.example", 105 + 2 * 60 * 60 + 1));
    }

    #[test]
    fn seed_freeze_restores_only_active_cooldowns() {
        let mut policy = policy();
        policy.seed_freeze("active.example", 500, 100);
        policy.seed_freeze("expired.example", 50, 100);
        assert!(policy.is_frozen("active.example", 200));
        assert!(!policy.is_frozen("expired.example", 200));
    }

    #[test]
    fn two_failed_probes_freeze() {
        let mut policy = LearningPolicy::new(PolicyConfig {
            max_probe_failures: 2,
            ..PolicyConfig::default()
        });
        policy.on_failure("example.com", Route::Proxy, false, ErrorClass::Refused, 0);
        policy.on_probe_result("example.com", Route::Proxy, Route::Direct, false, 10);
        // cooldown is 60s in the default config
        policy.on_failure("example.com", Route::Proxy, false, ErrorClass::Refused, 100);
        assert!(matches!(
            policy.on_probe_result("example.com", Route::Proxy, Route::Direct, false, 110),
            Action::Freeze { .. }
        ));
        assert!(policy.is_frozen("example.com", 111));
    }

    #[test]
    fn pinned_is_ignored() {
        let mut policy = policy();
        policy.pin("example.com", Route::Direct);
        assert_eq!(
            policy.on_failure("example.com", Route::Direct, false, ErrorClass::Refused, 0),
            Action::None
        );
    }

    #[test]
    fn seed_restores_pinned_rule() {
        let mut policy = policy();
        policy.seed_rules(&[LearnedRule {
            key: "chatgpt.com".into(),
            kind: crate::model::RuleKind::Domain,
            route: Route::Proxy,
            source: RuleSource::Manual,
            pinned: true,
            confidence: 1.0,
            last_error: None,
            last_error_at: None,
            updated_at: 0,
        }]);
        assert!(policy.state("chatgpt.com").unwrap().pinned);
        assert_eq!(
            policy.on_failure("chatgpt.com", Route::Proxy, false, ErrorClass::Timeout, 0),
            Action::None
        );
    }

    #[test]
    fn observation_updates_seeded_route() {
        let mut policy = policy();
        policy.seed_failure("example.com", 0);
        policy.on_failure("example.com", Route::Proxy, false, ErrorClass::Timeout, 1);
        assert_eq!(policy.state("example.com").unwrap().current, Route::Proxy);
    }

    #[test]
    fn ru_needs_two_failures_in_window() {
        let mut policy = policy();
        assert_eq!(
            policy.on_failure("yandex.ru", Route::Direct, true, ErrorClass::Timeout, 0),
            Action::None
        );
        assert_eq!(
            policy.on_failure("yandex.ru", Route::Direct, true, ErrorClass::Timeout, 10),
            Action::Probe {
                from: Route::Direct,
                to: Route::Proxy
            }
        );
    }

    #[test]
    fn ru_window_expires() {
        let mut policy = policy();
        policy.on_failure("yandex.ru", Route::Direct, true, ErrorClass::Timeout, 0);
        assert_eq!(
            policy.on_failure(
                "yandex.ru",
                Route::Direct,
                true,
                ErrorClass::Timeout,
                40 * 60
            ),
            Action::None
        );
    }

    #[test]
    fn success_clears_failures() {
        let mut policy = policy();
        policy.on_failure("example.com", Route::Proxy, true, ErrorClass::Timeout, 0);
        policy.on_success("example.com", Route::Proxy, 1);
        assert_eq!(
            policy.on_failure("example.com", Route::Proxy, true, ErrorClass::Timeout, 2),
            Action::None
        );
    }

    #[test]
    fn freeze_after_too_many_switches() {
        let mut policy = LearningPolicy::new(PolicyConfig {
            probe_cooldown_secs: 0,
            ..PolicyConfig::default()
        });
        let mut current = Route::Direct;
        let mut froze = false;
        for i in 0..5 {
            let now = i * (3 * 60 * 60);
            policy.on_failure("flap.example", current, false, ErrorClass::Refused, now);
            let action =
                policy.on_probe_result("flap.example", current, current.opposite(), true, now + 1);
            match action {
                Action::Persist { .. } => current = current.opposite(),
                Action::Freeze { .. } => {
                    froze = true;
                    break;
                }
                other => panic!("unexpected action: {other:?}"),
            }
        }
        assert!(froze, "expected a freeze after four switches");
    }
}

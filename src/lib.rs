//! # codex-budget-guard
//!
//! Budget enforcement for [OpenAI Codex CLI](https://github.com/openai/codex).
//!
//! Tracks token spending in daily, weekly and monthly windows. A window starts
//! when the guard is created and renews by itself after 1, 7 or 30 days.
//!
//! * Halt: any one budget is used up (its limit plus the tolerance).
//! * Throttle: from 75% used, a cheaper model from the ladder is suggested;
//!   from 90%, the cheapest one.
//!
//! The guard only advises. Your code must act on the answer.
//!
//! ## Quick start
//!
//! ```
//! use codex_budget_guard::{BudgetAction, BudgetConfig, BudgetGuard};
//!
//! let config = BudgetConfig::builder()
//!     .daily(500_000)
//!     .weekly(2_500_000)
//!     .monthly(10_000_000)
//!     .build();
//! let mut guard = BudgetGuard::new("my-codex-session", config);
//!
//! // After each API call, report token usage:
//! guard.record(1200, "gpt-5-codex").unwrap();
//!
//! match guard.recommend_action() {
//!     BudgetAction::Proceed(model) => println!("Use model: {model}"),
//!     BudgetAction::Throttle(model) => println!("Throttled to: {model}"),
//!     BudgetAction::Halt => println!("Budget exhausted!"),
//! }
//! ```

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// Re-export for convenience
pub use conservation_checker::Phase;

// ── Errors ────────────────────────────────────────────────────────────────────

/// Errors that can occur during budget guard operations.
#[derive(Debug, thiserror::Error)]
pub enum BudgetError {
    /// The named budget period has not been registered.
    #[error("budget period '{0}' is not registered")]
    NotRegistered(String),
    /// Serialization/deserialization failure for audit snapshots.
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    /// I/O error during file operations.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// A limit or tolerance that is not a finite number cannot be saved.
    #[error("budget period '{0}' has a limit that is not a finite number")]
    NotFinite(String),
}

// ── Budget types ──────────────────────────────────────────────────────────────

/// Supported budget period windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BudgetPeriod {
    /// Resets every 24 hours.
    Daily,
    /// Resets every 7 days.
    Weekly,
    /// Resets every 30 days.
    Monthly,
}

impl BudgetPeriod {
    fn label(&self) -> &'static str {
        match self {
            BudgetPeriod::Daily => "daily",
            BudgetPeriod::Weekly => "weekly",
            BudgetPeriod::Monthly => "monthly",
        }
    }

    /// Human-readable labels for each budget period.
    pub fn labels() -> [&'static str; 3] {
        ["daily", "weekly", "monthly"]
    }

    const ALL: [BudgetPeriod; 3] = [Self::Daily, Self::Weekly, Self::Monthly];

    fn length_ms(self) -> i64 {
        const DAY: i64 = 86_400_000;
        match self {
            BudgetPeriod::Daily => DAY,
            BudgetPeriod::Weekly => 7 * DAY,
            BudgetPeriod::Monthly => 30 * DAY,
        }
    }
}

/// Configuration for token budget limits across time windows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetConfig {
    /// Maximum tokens allowed per day. `None` means unlimited.
    pub daily: Option<f64>,
    /// Maximum tokens allowed per week. `None` means unlimited.
    pub weekly: Option<f64>,
    /// Maximum tokens allowed per month. `None` means unlimited.
    pub monthly: Option<f64>,
    /// Tolerance fraction (0.0–1.0) applied to each budget. A tolerance of
    /// 0.05 means you can overshoot by 5% before being considered violated.
    /// Default: 0.0 (strict).
    #[serde(default)]
    pub tolerance: f64,
    /// Optional model tier ladder for auto-throttle. Each entry is a model
    /// slug that represents one step down in capability/cost. When budget
    /// depletion reaches critical phases, the guard steps down this ladder.
    #[serde(default = "default_throttle_ladder")]
    pub throttle_ladder: Vec<String>,
    /// Number of `record()` calls before a cheaper model is suggested. It does
    /// not delay `Halt`. Default: 0.
    #[serde(default = "default_warmup_records")]
    pub warmup_records: usize,
}

fn default_throttle_ladder() -> Vec<String> {
    vec![
        "gpt-5-codex".to_string(),
        "gpt-4.1".to_string(),
        "gpt-4.1-mini".to_string(),
        "gpt-4.1-nano".to_string(),
    ]
}

fn default_warmup_records() -> usize {
    0
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            daily: Some(500_000.0),
            weekly: Some(2_500_000.0),
            monthly: Some(10_000_000.0),
            tolerance: 0.0,
            throttle_ladder: default_throttle_ladder(),
            warmup_records: default_warmup_records(),
        }
    }
}

/// Builder for `BudgetConfig`.
#[derive(Debug, Default)]
pub struct BudgetConfigBuilder {
    daily: Option<f64>,
    weekly: Option<f64>,
    monthly: Option<f64>,
    tolerance: f64,
    throttle_ladder: Option<Vec<String>>,
    warmup_records: Option<usize>,
}

impl BudgetConfigBuilder {
    /// Set daily token limit.
    pub fn daily(mut self, tokens: u64) -> Self {
        self.daily = Some(tokens as f64);
        self
    }
    /// Set weekly token limit.
    pub fn weekly(mut self, tokens: u64) -> Self {
        self.weekly = Some(tokens as f64);
        self
    }
    /// Set monthly token limit.
    pub fn monthly(mut self, tokens: u64) -> Self {
        self.monthly = Some(tokens as f64);
        self
    }
    /// Set budget tolerance fraction (0.0 = strict, 0.05 = allow 5% overshoot).
    pub fn tolerance(mut self, tol: f64) -> Self {
        self.tolerance = tol.clamp(0.0, 1.0);
        self
    }
    /// Set the throttle ladder (ordered most → least capable).
    pub fn throttle_ladder(mut self, ladder: Vec<String>) -> Self {
        self.throttle_ladder = Some(ladder);
        self
    }
    /// Set the number of records before a cheaper model is suggested.
    pub fn warmup_records(mut self, n: usize) -> Self {
        self.warmup_records = Some(n);
        self
    }
    /// Build the `BudgetConfig`.
    pub fn build(self) -> BudgetConfig {
        BudgetConfig {
            daily: self.daily,
            weekly: self.weekly,
            monthly: self.monthly,
            tolerance: self.tolerance,
            throttle_ladder: self.throttle_ladder.unwrap_or_else(default_throttle_ladder),
            warmup_records: self.warmup_records.unwrap_or_else(default_warmup_records),
        }
    }
}

impl BudgetConfig {
    /// Create a builder for `BudgetConfig`.
    pub fn builder() -> BudgetConfigBuilder {
        BudgetConfigBuilder::default()
    }

}

// ── Suggested action ──────────────────────────────────────────────────────────

/// The action the budget guard recommends before the next API call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetAction {
    /// Budget healthy. Use the originally-requested model slug.
    Proceed(String),
    /// 75% or more of a budget is used. Use this model.
    Throttle(String),
    /// At least one budget is used up. Should block further requests.
    Halt,
}

// ── Audit snapshot ────────────────────────────────────────────────────────────

/// A point-in-time snapshot of all budget state, suitable for logging, audit, or
/// recovery via `BudgetGuard::from_snapshot`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetSnapshot {
    /// Session identifier.
    pub session_id: String,
    /// When this snapshot was taken (Unix millis).
    pub timestamp_ms: i64,
    /// Serialized budget periods (conservation-checker state, period params).
    pub periods: BTreeMap<String, PeriodSnapshot>,
    /// Cumulative total tokens spent across all periods.
    pub cumulative_total: f64,
    /// Current throttle level index (0 = full speed, >0 = downgraded).
    pub throttle_level: usize,
    /// The model currently in use.
    pub active_model: String,
}

/// Snapshot of a single budget period's state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeriodSnapshot {
    /// Token limit for this period.
    pub limit: f64,
    /// Tokens consumed so far in this period.
    pub consumed: f64,
    /// Remaining tokens.
    pub remaining: f64,
    /// Whether the budget is currently violated.
    pub violated: bool,
    /// `Stable`, `PreTransition` (75% used) or `Transitioning` (90% used).
    pub phase: Phase,
    /// Change in remaining tokens per record (zero or negative).
    pub drift_rate: f64,
    /// When the current window began (Unix millis). Older snapshots lack it.
    #[serde(default)]
    pub window_start_ms: Option<i64>,
}

// ── Spending record ───────────────────────────────────────────────────────────

/// A single spending record kept for history/audit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpendingRecord {
    /// Timestamp when the record was created (Unix millis).
    pub timestamp_ms: i64,
    /// Tokens consumed in this call.
    pub tokens: f64,
    /// Model slug used for this call.
    pub model: String,
}

// ── BudgetGuard ───────────────────────────────────────────────────────────────

/// Token budget guard for Codex CLI sessions.
///
/// ## Audit snapshots
///
/// Call [`snapshot_json`](BudgetGuard::snapshot_json) periodically or on
/// shutdown to persist spending for billing or forensics. Restore with
/// [`from_snapshot`](BudgetGuard::from_snapshot).
pub struct BudgetGuard {
    /// Session identifier (e.g. thread ID or user identity).
    session_id: String,
    /// Configuration for budget limits.
    config: BudgetConfig,
    /// Spending in the current window of each configured period.
    windows: Vec<Window>,
    /// Number of `record()` calls so far.
    record_count: usize,
    /// Cumulative tokens spent across all periods.
    cumulative_total: f64,
    /// Current throttle level index (0 = no throttle).
    throttle_level: usize,
    /// The model slug that was last requested.
    active_model: String,
    /// History of recent spending records (for rollup/display).
    history: Vec<SpendingRecord>,
}

#[derive(Clone, Copy)]
struct Window {
    period: BudgetPeriod,
    limit: f64,
    used: f64,
    records: usize,
    start_ms: i64,
}

impl Window {
    /// The window as it stands at `now_ms`, renewed if its time has passed.
    fn at(mut self, now_ms: i64) -> Self {
        let length = self.period.length_ms();
        let passed = now_ms.saturating_sub(self.start_ms);
        if passed >= length {
            self.start_ms = self.start_ms.saturating_add(passed - passed % length);
            self.used = 0.0;
            self.records = 0;
        }
        self
    }

    fn cap(&self, tolerance: f64) -> f64 {
        self.limit + self.limit * tolerance
    }

    /// Written so that a limit that is not a number counts as used up.
    fn exhausted(&self, tolerance: f64) -> bool {
        !matches!(
            self.used.partial_cmp(&self.cap(tolerance)),
            Some(std::cmp::Ordering::Less)
        )
    }

    fn phase(&self) -> Phase {
        if self.used >= 0.9 * self.limit {
            Phase::Transitioning
        } else if self.used >= 0.75 * self.limit {
            Phase::PreTransition
        } else {
            Phase::Stable
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl BudgetGuard {
    /// Create a new budget guard for a session.
    ///
    /// Each configured period starts now with its full allowance.
    pub fn new(session_id: impl Into<String>, config: BudgetConfig) -> Self {
        let now = now_ms();
        let windows = BudgetPeriod::ALL
            .into_iter()
            .filter_map(|period| {
                Some(Window {
                    period,
                    limit: config.limit_for_period(period)?,
                    used: 0.0,
                    records: 0,
                    start_ms: now,
                })
            })
            .collect();
        let active_model = config
            .throttle_ladder
            .first()
            .cloned()
            .unwrap_or_else(|| "unknown".to_string());

        Self {
            session_id: session_id.into(),
            config,
            windows,
            record_count: 0,
            cumulative_total: 0.0,
            throttle_level: 0,
            active_model,
            history: Vec::new(),
        }
    }

    /// Restore a `BudgetGuard` from a previously saved `BudgetSnapshot`.
    ///
    /// Limits and tolerance come from `config`; spending comes from the
    /// snapshot. A window whose time has passed starts empty.
    pub fn from_snapshot(snapshot: BudgetSnapshot, config: BudgetConfig) -> Self {
        let mut guard = Self::new(snapshot.session_id, config);
        for window in &mut guard.windows {
            match snapshot.periods.get(window.period.label()) {
                Some(saved) => {
                    window.used = saved.consumed.max(0.0);
                    window.start_ms = saved.window_start_ms.unwrap_or(snapshot.timestamp_ms);
                }
                None => window.start_ms = now_ms(),
            }
        }
        guard.cumulative_total = snapshot.cumulative_total;
        guard.throttle_level = snapshot.throttle_level;
        guard.active_model = snapshot.active_model;
        guard
    }

    /// Record token usage for an API call.
    ///
    /// Adds `tokens` to every configured period.
    /// Call this after each API response completes with the returned
    /// `TokenUsage.total_tokens`.
    ///
    /// Returns the current [`BudgetAction`] recommendation.
    ///
    /// # Errors
    ///
    /// Returns `BudgetError::NotRegistered` if no budgets are configured.
    pub fn record(&mut self, tokens: u64, model: &str) -> Result<BudgetAction, BudgetError> {
        if self.windows.is_empty() {
            return Err(BudgetError::NotRegistered("no budget periods".into()));
        }
        let tokens = tokens as f64;
        let now = now_ms();

        self.record_count += 1;
        self.cumulative_total += tokens;
        self.active_model = model.to_string();
        self.history.push(SpendingRecord {
            timestamp_ms: now,
            tokens,
            model: model.to_string(),
        });

        for window in &mut self.windows {
            *window = window.at(now);
            window.used += tokens;
            window.records += 1;
        }

        let action = self.recommend_action();
        self.throttle_level = match &action {
            BudgetAction::Throttle(next) => self.rung(next).unwrap_or(0),
            BudgetAction::Proceed(model) => self.rung(model).unwrap_or(0),
            BudgetAction::Halt => self.throttle_level,
        };
        Ok(action)
    }

    fn rung(&self, model: &str) -> Option<usize> {
        self.config.throttle_ladder.iter().position(|m| m == model)
    }

    /// Determine the recommended action based on current budget state.
    ///
    /// - Any budget used up (limit plus tolerance) → `Halt`
    /// - Any budget 90% used → `Throttle` to the last model of the ladder
    /// - Any budget 75% used → `Throttle` one rung below the current model
    /// - Otherwise → `Proceed` with the current model
    ///
    /// A current model that is not on the ladder counts as the first rung.
    pub fn recommend_action(&self) -> BudgetAction {
        let now = now_ms();
        let tolerance = self.config.tolerance;
        let windows: Vec<Window> = self.windows.iter().map(|w| w.at(now)).collect();
        if windows.iter().any(|w| w.exhausted(tolerance)) {
            return BudgetAction::Halt;
        }
        let phases = || windows.iter().map(Window::phase);
        let ladder = &self.config.throttle_ladder;
        let next = if self.record_count < self.config.warmup_records {
            None
        } else if phases().any(|p| p == Phase::Transitioning) {
            ladder.last()
        } else if phases().any(|p| p == Phase::PreTransition) {
            let current = self.rung(&self.active_model).unwrap_or(0);
            ladder.get(current + 1).or_else(|| ladder.last())
        } else {
            None
        };
        match next {
            Some(model) => BudgetAction::Throttle(model.clone()),
            None => BudgetAction::Proceed(self.active_model.clone()),
        }
    }

    /// Tokens used in the current window, or `None` if not configured.
    pub fn used(&self, period: BudgetPeriod) -> Option<f64> {
        self.windows
            .iter()
            .find(|w| w.period == period)
            .map(|w| w.at(now_ms()).used)
    }

    /// Tokens left before the limit (not counting tolerance), at least zero.
    pub fn remaining(&self, period: BudgetPeriod) -> Option<f64> {
        let limit = self.config.limit_for_period(period)?;
        self.used(period).map(|used| (limit - used).max(0.0))
    }

    /// Generate a Serde audit snapshot of all budget state.
    ///
    /// Serializes every budget period's current value, phase, drift rate,
    /// and violation status as structured JSON. Use for persistent logging,
    /// billing, or recovery.
    pub fn snapshot_json(&self) -> Result<String, BudgetError> {
        let mut periods = BTreeMap::new();
        let now = now_ms();
        let tolerance = self.config.tolerance;

        for window in self.windows.iter().map(|w| w.at(now)) {
            let label = window.period.label().to_string();
            if !window.cap(tolerance).is_finite() {
                return Err(BudgetError::NotFinite(label));
            }
            periods.insert(
                label,
                PeriodSnapshot {
                    limit: window.limit,
                    consumed: window.used,
                    remaining: (window.limit - window.used).max(0.0),
                    violated: window.used > window.cap(tolerance),
                    phase: window.phase(),
                    drift_rate: if window.records == 0 {
                        0.0
                    } else {
                        -window.used / window.records as f64
                    },
                    window_start_ms: Some(window.start_ms),
                },
            );
        }

        let snapshot = BudgetSnapshot {
            session_id: self.session_id.clone(),
            timestamp_ms: now,
            periods,
            cumulative_total: self.cumulative_total,
            throttle_level: self.throttle_level,
            active_model: self.active_model.clone(),
        };

        Ok(serde_json::to_string_pretty(&snapshot)?)
    }

    /// Start a new window for a period now, with its full allowance.
    ///
    /// # Errors
    ///
    /// Returns `BudgetError::NotRegistered` if the period is not configured.
    pub fn reset_period(&mut self, period: BudgetPeriod) -> Result<(), BudgetError> {
        let window = self
            .windows
            .iter_mut()
            .find(|w| w.period == period)
            .ok_or_else(|| BudgetError::NotRegistered(period.label().to_string()))?;
        window.used = 0.0;
        window.records = 0;
        window.start_ms = now_ms();
        Ok(())
    }

    /// Total tokens recorded across all periods.
    pub fn cumulative_total(&self) -> f64 {
        self.cumulative_total
    }

    /// Number of `record()` calls made so far.
    pub fn record_count(&self) -> usize {
        self.record_count
    }

    /// Current throttle level (0 = no throttle, 1+ = downgraded).
    pub fn throttle_level(&self) -> usize {
        self.throttle_level
    }

    /// Get spending history (oldest first).
    pub fn history(&self) -> &[SpendingRecord] {
        &self.history
    }
}

// ── Internal helpers ──────────────────────────────────────────────────────────

impl BudgetConfig {
    fn limit_for_period(&self, period: BudgetPeriod) -> Option<f64> {
        match period {
            BudgetPeriod::Daily => self.daily,
            BudgetPeriod::Weekly => self.weekly,
            BudgetPeriod::Monthly => self.monthly,
        }
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> BudgetConfig {
        BudgetConfig::builder()
            .daily(1000)
            .weekly(5000)
            .monthly(20_000)
            .build()
    }

    #[test]
    fn new_guard_starts_healthy() {
        let guard = BudgetGuard::new("test-session", test_config());
        assert_eq!(guard.cumulative_total(), 0.0);
        assert_eq!(guard.record_count(), 0);
        assert_eq!(guard.throttle_level(), 0);
        assert_eq!(guard.windows.len(), 3);
    }

    #[test]
    fn record_deducts_from_budget() {
        let mut guard = BudgetGuard::new("test-session", test_config());
        guard.record(100, "gpt-5-codex").unwrap();
        assert_eq!(guard.cumulative_total(), 100.0);
        assert_eq!(guard.record_count(), 1);

        // daily remaining should be 1000 - 100 = 900
        assert_eq!(guard.remaining(BudgetPeriod::Daily), Some(900.0));
    }

    #[test]
    fn record_multiple_deducts_cumulatively() {
        let mut guard = BudgetGuard::new("test-session", test_config());
        guard.record(300, "gpt-5-codex").unwrap();
        guard.record(400, "gpt-5-codex").unwrap();
        guard.record(200, "gpt-5-codex").unwrap();
        assert_eq!(guard.cumulative_total(), 900.0);

        // daily: 1000 - 900 = 100 remaining
        assert_eq!(guard.remaining(BudgetPeriod::Daily), Some(100.0));
        // weekly: 5000 - 900 = 4100
        assert_eq!(guard.remaining(BudgetPeriod::Weekly), Some(4100.0));
    }

    #[test]
    fn exhaust_budget_returns_halt() {
        let config = BudgetConfig::builder().daily(100).build();
        let mut guard = BudgetGuard::new("test", config);
        guard.record(50, "gpt-5-codex").unwrap();
        guard.record(50, "gpt-5-codex").unwrap();
        let action = guard.record(1, "gpt-5-codex").unwrap();
        assert_eq!(action, BudgetAction::Halt);
    }

    #[test]
    fn budget_approaching_limit_throttles() {
        let config = BudgetConfig::builder()
            .daily(5000) // large enough to avoid full exhaustion after 5 records
            .warmup_records(1)
            .build();
        let mut guard = BudgetGuard::new("test", config);

        // Spend aggressively — 5 turns of 800 each = 4000 of 5000
        for _ in 0..5 {
            guard.record(800, "gpt-5-codex").unwrap();
        }

        let action = guard.recommend_action();
        // With 4000/5000 consumed, phase should be PreTransition or Transitioning
        // which maps to Throttle
        match action {
            BudgetAction::Throttle(_) => {} // expected
            other => panic!("expected Throttle, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_serialization_roundtrip() {
        let mut guard = BudgetGuard::new("test-session", test_config());
        guard.record(500, "gpt-5-codex").unwrap();

        let json = guard.snapshot_json().unwrap();
        let snapshot: BudgetSnapshot = serde_json::from_str(&json).unwrap();

        assert_eq!(snapshot.session_id, "test-session");
        assert_eq!(snapshot.cumulative_total, 500.0);
        assert!(snapshot.periods.contains_key("daily"));
        assert!(snapshot.periods.contains_key("weekly"));
        assert!(snapshot.periods.contains_key("monthly"));

        // Restore from snapshot
        let restored = BudgetGuard::from_snapshot(snapshot, test_config());
        assert_eq!(restored.cumulative_total(), 500.0);
    }

    #[test]
    fn reset_period_restores_allowance() {
        let mut guard = BudgetGuard::new("test", test_config());
        guard.record(900, "gpt-5-codex").unwrap();
        assert_eq!(guard.remaining(BudgetPeriod::Daily), Some(100.0));

        guard.reset_period(BudgetPeriod::Daily).unwrap();
        assert_eq!(guard.remaining(BudgetPeriod::Daily), Some(1000.0));
    }

    #[test]
    fn custom_ladder_respected() {
        let config = BudgetConfig::builder()
            .daily(500) // larger budget
            .throttle_ladder(vec![
                "my-big-model".into(),
                "my-small-model".into(),
            ])
            .warmup_records(1)
            .build();
        let mut guard = BudgetGuard::new("test", config);
        guard.record(250, "my-big-model").unwrap();
        guard.record(250, "my-big-model").unwrap();
        // 250*2 = 500 consumed, but tolerance=0 means we haven't exceeded
        // The daily should be exhausted (0 remaining), so this might Halt.
        // Let's use 400 total budget and consume 350 via a single record:
        drop(guard);

        let config = BudgetConfig::builder()
            .daily(100)
            .throttle_ladder(vec![
                "my-big-model".into(),
                "my-small-model".into(),
            ])
            .warmup_records(2) // need 2 records
            .build();
        let mut guard = BudgetGuard::new("test", config);
        guard.record(40, "my-big-model").unwrap(); // 40 used
        guard.record(40, "my-big-model").unwrap(); // 80 used, 20 remain → PreTransition
        let action = guard.recommend_action();
        match &action {
            BudgetAction::Throttle(model) => {
                // The test just validates we get a Throttle response
                // (could be first or second rung depending on phase)
                assert!(!model.is_empty());
            }
            _ => panic!("expected Throttle, got {action:?}"),
        }
    }

    #[test]
    fn serializable_snapshot() {
        // Verify that snapshot can be (de)serialized via JSON
        let mut guard = BudgetGuard::new("serde-test", test_config());
        guard.record(100, "gpt-5-codex").unwrap();
        let json = guard.snapshot_json().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["session_id"], "serde-test");
        assert_eq!(parsed["cumulative_total"], 100.0);
        assert!(parsed["periods"]["daily"]["remaining"].as_f64().unwrap() >= 0.0);
    }

    #[test]
    fn history_tracks_records() {
        let mut guard = BudgetGuard::new("test", test_config());
        guard.record(100, "gpt-5-codex").unwrap();
        guard.record(200, "gpt-4.1").unwrap();
        assert_eq!(guard.history().len(), 2);
        assert_eq!(guard.history()[0].tokens, 100.0);
        assert_eq!(guard.history()[1].model, "gpt-4.1");
    }

    #[test]
    fn no_budget_periods_returns_error() {
        let config = BudgetConfig::default();
        let mut guard = BudgetGuard::new("test", BudgetConfig {
            daily: None,
            weekly: None,
            monthly: None,
            ..config
        });
        let result = guard.record(100, "gpt-5-codex");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("no budget periods"));
    }

    #[test]
    fn phase_snapshots_integration() {
        let config = BudgetConfig::builder()
            .daily(500)
            .tolerance(0.0)
            .warmup_records(1)
            .build();
        let mut guard = BudgetGuard::new("phase-test", config);

        // Spend a little
        guard.record(100, "gpt-5-codex").unwrap();
        let snap = guard.snapshot_json().unwrap();
        let sv: serde_json::Value = serde_json::from_str(&snap).unwrap();
        assert_eq!(sv["periods"]["daily"]["consumed"], 100.0);
        assert_eq!(sv["periods"]["daily"]["remaining"], 400.0);
    }

    #[test]
    fn unregistered_period_reset_returns_error() {
        let config = BudgetConfig::builder().daily(100).build();
        let mut guard = BudgetGuard::new("test", config);
        // weekly wasn't registered
        let result = guard.reset_period(BudgetPeriod::Weekly);
        assert!(result.is_err());
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn windows_renew_only_after_their_length() {
        let window = Window {
            period: BudgetPeriod::Daily,
            limit: 10.0,
            used: 4.0,
            records: 1,
            start_ms: 1000,
        };
        const DAY: i64 = 86_400_000;
        assert_eq!(window.at(999 + DAY).used, 4.0);
        assert_eq!(window.at(1000 + DAY).used, 0.0);
        assert_eq!(window.at(5000 + 3 * DAY).start_ms, 1000 + 3 * DAY);
        assert_eq!(window.at(0).used, 4.0);
    }
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

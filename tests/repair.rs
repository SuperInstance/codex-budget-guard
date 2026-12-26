use codex_budget_guard::*;

fn config() -> BudgetConfig {
    BudgetConfig::builder()
        .daily(1000)
        .weekly(100_000)
        .monthly(1_000_000)
        .warmup_records(1)
        .build()
}

fn only_daily() -> BudgetConfig {
    BudgetConfig {
        weekly: None,
        monthly: None,
        ..config()
    }
}

#[test]
fn one_exhausted_budget_halts() {
    let mut guard = BudgetGuard::new("s", config());
    assert_eq!(
        guard.record(1000, "gpt-5-codex").unwrap(),
        BudgetAction::Halt
    );
}

#[test]
fn a_small_spend_does_not_throttle() {
    let mut guard = BudgetGuard::new("s", config());
    for _ in 0..6 {
        let action = guard.record(10, "gpt-5-codex").unwrap();
        assert_eq!(action, BudgetAction::Proceed("gpt-5-codex".into()));
    }
}

#[test]
fn throttling_never_suggests_a_dearer_model() {
    let mut guard = BudgetGuard::new("s", config());
    let action = guard.record(800, "gpt-4.1-mini").unwrap();
    assert_eq!(action, BudgetAction::Throttle("gpt-4.1-nano".into()));
    assert_eq!(guard.throttle_level(), 3);
}

#[test]
fn a_day_old_spend_no_longer_counts_today() {
    let mut guard = BudgetGuard::new("s", only_daily());
    guard.record(1000, "gpt-5-codex").unwrap();
    let mut json: serde_json::Value =
        serde_json::from_str(&guard.snapshot_json().unwrap()).unwrap();
    let two_days_ago = json["timestamp_ms"].as_i64().unwrap() - 2 * 86_400_000;
    json["timestamp_ms"] = two_days_ago.into();
    for period in json["periods"].as_object_mut().unwrap().values_mut() {
        period["window_start_ms"] = two_days_ago.into();
    }
    let restored = BudgetGuard::from_snapshot(serde_json::from_value(json).unwrap(), only_daily());
    assert!(matches!(
        restored.recommend_action(),
        BudgetAction::Proceed(_)
    ));
}

#[test]
fn a_restored_guard_keeps_its_tolerance() {
    let config = BudgetConfig::builder().daily(1000).tolerance(0.5).build();
    let mut guard = BudgetGuard::new("s", config.clone());
    guard.record(1200, "gpt-4.1-nano").unwrap();
    let snapshot = serde_json::from_str(&guard.snapshot_json().unwrap()).unwrap();
    let restored = BudgetGuard::from_snapshot(snapshot, config);
    assert_ne!(restored.recommend_action(), BudgetAction::Halt);
}

#[test]
fn a_limit_that_is_not_a_number_halts() {
    let mut config = config();
    config.daily = Some(f64::NAN);
    let guard = BudgetGuard::new("s", config);
    assert_eq!(guard.recommend_action(), BudgetAction::Halt);
    assert!(guard.snapshot_json().is_err());
}

/// Example: Phase detection visualization.
///
/// Shows how the `PreTransition` / `Transitioning` phases follow the share
/// of a budget that is used.
use codex_budget_guard::{
    BudgetAction, BudgetConfig, BudgetGuard, BudgetPeriod, BudgetSnapshot, Phase,
};

const SPENDING_PATTERN: &[u64] = &[
    2_000,  // turn 1: baseline
    2_500,  // turn 2: slight increase
    3_000,  // turn 3: steady
    4_000,  // turn 4: accelerating
    6_000,  // turn 5: PreTransition territory
    10_000, // turn 6: spending fast → Transitioning
    15_000, // turn 7: 🚨 critical
    5_000,  // turn 8: user slows down (Resolving)
    2_000,  // turn 9: back to baseline
];

fn main() {
    println!("=== Budget Guard Phase Detection Demo ===\n");

    let config = BudgetConfig::builder()
        .daily(100_000)
        .warmup_records(3)
        .build();

    let mut guard = BudgetGuard::new("phase-demo", config);

    for (i, &spend) in SPENDING_PATTERN.iter().enumerate() {
        let action = guard.record(spend, "gpt-5-codex").unwrap();
        let daily_remaining = guard.remaining(BudgetPeriod::Daily).unwrap_or(0.0);
        let snapshot: BudgetSnapshot =
            serde_json::from_str(&guard.snapshot_json().unwrap()).unwrap();
        let daily_phase = snapshot.periods["daily"].phase;
        let drift = snapshot.periods["daily"].drift_rate;

        let phase_icon = match daily_phase {
            Phase::Stable => "✅",
            Phase::PreTransition => "⚠️",
            Phase::Transitioning => "🚨",
            Phase::Resolving => "🔄",
        };

        let action_str = match &action {
            BudgetAction::Proceed(m) => format!("Proceed({m})"),
            BudgetAction::Throttle(m) => format!("Throttle→{m}"),
            BudgetAction::Halt => "HALT".into(),
        };

        println!(
            "Turn {:2}: spent {:>5} tokens | remaining: {:>6.0} | phase: {} {:?} (drift: {:>+.0}/rec) | action: {}",
            i + 1,
            spend,
            daily_remaining,
            phase_icon,
            daily_phase,
            drift,
            action_str,
        );
    }

    println!("\n--- Key takeaways ---");
    println!("• Stable → Budget well within limits, full speed ahead");
    println!("• PreTransition → 75% used, one rung down");
    println!("• Transitioning → 90% used, cheapest model");
}

# codex-budget-guard

> 💰 Budget enforcement for [OpenAI Codex CLI](https://github.com/openai/codex).

**Codex is brilliant.** It's the best coding agent in a terminal. But every `codex 'fix this bug'` costs tokens — and tokens cost money. Codex burns through models like GPT-5-codex, which adds up fast when you're iterating.

**This crate helps keep it from being expensive.**

You tell it what each call used; it tells you what to do next:

- **Set a budget** — daily, weekly, and monthly token limits
- **Get warned** before you exceed it — at 75% and 90% used
- **Suggest a cheaper model** when you're close — GPT-5 → GPT-4.1 → GPT-4.1-mini → GPT-4.1-nano
- **Audit snapshots** — Serde-serialized checkpoints for billing and forensics

## How it works

```text
┌─────────────────────────────────────────────────────┐
│                   Codex CLI                         │
│  ┌─────────────┐  ┌──────────────┐  ┌────────────┐ │
│  │ TokenUsage   │  │ ModelRouter │  │  Responses  │ │
│  │ (input+      │──│ (which model │  │  API call   │ │
│  │  output+     │  │  to use?)    │  │            │ │
│  │  reasoning)  │  └──────┬───────┘  └─────┬──────┘ │
│  └──────┬──────┘         │                 │       │
│         │                │                 │       │
└─────────┼────────────────┼─────────────────┼───────┘
          │                │                 │
          ▼                ▼                 ▼
┌─────────────────────────────────────────────────────┐
│               codex-budget-guard                    │
│                                                     │
│  ┌─────────────────────────────────────────────┐   │
│  │         BudgetGuard                          │   │
│  │  ┌──────────┐  ┌──────────┐  ┌──────────┐  │   │
│  │  │ Daily    │  │ Weekly   │  │ Monthly  │  │   │
│  │  │ budget   │  │ budget   │  │ budget   │  │   │
│  │  └────┬─────┘  └────┬─────┘  └────┬─────┘  │   │
│  │       │              │              │        │   │
│  │                                             │   │
│  │  Output: BudgetAction                       │   │
│  │  ├─ Proceed("gpt-5-codex")                  │   │
│  │  ├─ Throttle("gpt-4.1-mini")               │   │
│  │  └─ Halt                                    │   │
│  └─────────────────────────────────────────────┘   │
└─────────────────────────────────────────────────────┘
```

## Architecture context

At the time of writing, Codex CLI (openai/codex, 88K+ stars) tracks token usage through:

- **`codex_protocol::protocol::TokenUsage`** — total tokens, input tokens, cached tokens, output tokens, reasoning tokens per API call
- **`codex_core`** — session management, model routing, auto-compaction when context windows fill
- **`codex_analytics`** — tracks `TurnResolvedConfigFact` and other analytics events including model slug and token usage
- **`codex_models_manager`** — model metadata with context windows, speed tiers, service tiers, and personality configs

The integration happens at the **session + analytics layer**: after each turn's response completes with `TokenUsage`, you feed the total tokens into `BudgetGuard::record()`, get back a `BudgetAction`, and route accordingly.

## Usage

Add to your Codex-side `Cargo.toml`:

```toml
[dependencies]
codex-budget-guard = "0.2"
```

### Basic setup

```rust
use codex_budget_guard::{BudgetAction, BudgetConfig, BudgetGuard};

let config = BudgetConfig::builder()
    .daily(500_000)        // 500K tokens/day
    .weekly(2_500_000)     // 2.5M tokens/week
    .monthly(10_000_000)   // 10M tokens/month
    .tolerance(0.05)       // halt at 5% over the limit instead of at it
    .build();

let mut guard = BudgetGuard::new("codex-session-42", config);

// After each API response completes with token usage:
guard.record(1_200, "gpt-5-codex").unwrap();

// Before the next API call, check what model to use:
let action = guard.recommend_action();
match action {
    BudgetAction::Proceed(model) => { /* full speed */ }
    BudgetAction::Throttle(model) => { /* downgrade */ }
    BudgetAction::Halt => { /* block further calls */ }
}
```

### Integration point in Codex CLI

The natural integration point is in `codex-core`'s turn processing after a `ResponseEvent::Completed` is received:

```rust
# use codex_budget_guard::{BudgetAction, BudgetGuard};
# struct TokenUsage { total_tokens: i64 }
// In core/src/session/turn.rs or stream_events_utils.rs:

fn handle_response_completed(
    guard: &mut BudgetGuard,
    token_usage: &TokenUsage,
    model_slug: &str,
) -> BudgetAction {
    let total = token_usage.total_tokens.max(0) as u64;
    guard.record(total, model_slug).unwrap_or(BudgetAction::Proceed(model_slug.to_string()))
}

fn choose_model_for_next_turn(
    guard: &BudgetGuard,
    preferred_model: &str,
) -> String {
    match guard.recommend_action() {
        BudgetAction::Proceed(m) | BudgetAction::Throttle(m) => m,
        BudgetAction::Halt => {
            eprintln!("Budget exhausted — halting further requests");
            // The guard has already returned Halt; caller should handle
            preferred_model.to_string()
        }
    }
}
```

### Phases

Each period is labelled by how much of it is used:

| Phase | Used | Action |
|-------|------|--------|
| **Stable** | under 75% | Proceed with current model |
| **PreTransition** | 75% or more | One rung down the ladder |
| **Transitioning** | 90% or more | Last rung of the ladder |

Any one budget that is used up (limit plus tolerance) gives `Halt`. Windows
start when the guard is created and renew after 1, 7 and 30 days.

### Audit snapshots

Snapshot spending at any point for billing, history, or crash recovery:

```rust
# use codex_budget_guard::{BudgetConfig, BudgetGuard, BudgetSnapshot};
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let config = BudgetConfig::default();
# let guard = BudgetGuard::new("s", config.clone());
// Save
let json = guard.snapshot_json()?;
std::fs::write("budget-snapshot.json", &json)?;

// Restore later
let snapshot: BudgetSnapshot = serde_json::from_str(&json)?;
let guard = BudgetGuard::from_snapshot(snapshot, config);
# std::fs::remove_file("budget-snapshot.json")?;
# Ok(())
# }
```

Example snapshot output:

```json
{
  "session_id": "codex-session-42",
  "timestamp_ms": 1748815200000,
  "periods": {
    "daily": {
      "limit": 500000.0,
      "consumed": 234500.0,
      "remaining": 265500.0,
      "violated": false,
      "phase": "Stable",
      "drift_rate": -15000.0,
      "window_start_ms": 1748736000000
    },
    "weekly": {
      "limit": 2500000.0,
      "consumed": 890000.0,
      "remaining": 1610000.0,
      "violated": false,
      "phase": "Stable",
      "drift_rate": -12000.0,
      "window_start_ms": 1748736000000
    }
  },
  "cumulative_total": 890000.0,
  "throttle_level": 0,
  "active_model": "gpt-5-codex"
}
```

### Auto-throttle ladder

Configure the model tier ladder for automatic downgrades:

```rust
# use codex_budget_guard::BudgetConfig;
let config = BudgetConfig::builder()
    .daily(500_000)
    .throttle_ladder(vec![
        "gpt-5-codex".into(),
        "gpt-4.1".into(),
        "gpt-4.1-mini".into(),
        "gpt-4.1-nano".into(),
    ])
    .build();
```

From 75% used the guard suggests the model one rung below the one you last reported; from 90%, the last one. It only suggests: your code switches the model. The goal: keep you coding on a cheaper model instead of grinding to a halt.

## Run the examples

```bash
# Phases over a day of spending
cargo run --example phase_demo

# Full integration demo with simulated Codex sessions
cargo run --example integrated
```

## Status

This is an architectural integration blueprint. The crate compiles, passes all tests, and demonstrates the full integration pattern. To use it live inside Codex CLI:

1. Add `codex-budget-guard` to `codex-core/Cargo.toml`
2. Wire `BudgetGuard` into `Session` (it lives alongside the per-session state)
3. Call `guard.record()` in the `ResponseEvent::Completed` handler
4. Call `guard.recommend_action()` before building the next API request
5. Route `Throttle` to switch model slugs via `ModelsManager`

It counts the tokens you report; it does not read them from Codex, and it cannot block a call by itself.

## License

MIT

//! Speculative read-only prefetch, kept outside the turn loop.
//!
//! Interface: hand in a partial transcript, get back an optional plan; run the plan with a
//! caller-supplied fetcher; keep the result only if `still_valid` holds for the final text.
//! The caller owns the lifecycle (spawn, keep the `JoinHandle`, abort on mismatch). This
//! module holds no global state and has no dependency on the turn loop.
//!
//! Scope is deliberately one tool. Measured tool durations from `turn_log.sqlite`
//! (`tool_calls`, ok only): `sys_inspect` p50 0 ms (n=119), `fs_recent` p50 8 ms (n=21),
//! `sky_observe` p50 2607 ms (n=11). Only `sky_observe` is slow enough to be worth
//! prefetching; prefetching the others would save ~0 ms.
//!
//! The consumer must compare `Prefetch::args` with the arguments the model actually sends
//! and discard the prefetch on any difference. `sky_observe` callers must set
//! `hud_opened` themselves; a prefetch never opens UI.

use std::future::Future;

use serde_json::{json, Value};

/// A read-only tool call that can safely run before the user has finished speaking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadOnlyPlan {
    SkyObserve,
}

/// Result of a speculative run. `args` are the exact tool arguments that were satisfied.
#[derive(Debug, Clone, PartialEq)]
pub struct Prefetch {
    pub tool: &'static str,
    pub args: Value,
    pub value: Value,
}

impl ReadOnlyPlan {
    pub fn tool(&self) -> &'static str {
        match self {
            Self::SkyObserve => "sky_observe",
        }
    }

    pub fn args(&self) -> Value {
        match self {
            Self::SkyObserve => json!({ "open_hub": false, "refresh": false }),
        }
    }
}

/// Words that signal an action. Any of them vetoes speculation: a read-only reading of an
/// action request would be a guess.
const ACTION_WORDS: &[&str] = &[
    "remind",
    "timer",
    "alert",
    "set ",
    "open",
    "run ",
    "restart",
    "start ",
    "stop",
    "kill",
    "delete",
    "create",
    "send",
    "switch",
    "ricorda",
    "promemoria",
    "avviso",
    "imposta",
    "apri",
    "avvia",
    "riavvia",
    "ferma",
    "cancella",
    "lembra",
    "lembrete",
    "abre",
    "inicia",
    "reinicia",
    "para ",
    "apaga",
];

/// Map a (partial or final) transcript to a safe read-only plan, if any.
pub fn plan(text: &str) -> Option<ReadOnlyPlan> {
    let low = text.to_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| low.contains(k));
    if has(ACTION_WORDS) {
        return None;
    }
    if has(&[
        "weather",
        "forecast",
        "previsioni",
        "meteo",
        "previsão",
        "previsao",
    ]) {
        return Some(ReadOnlyPlan::SkyObserve);
    }
    None
}

/// Run the plan with a caller-supplied fetcher (for `sky_observe`: `sky::fetch_sky(loc, false)`).
pub async fn run<F, Fut>(plan: &ReadOnlyPlan, fetch: F) -> Prefetch
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Value>,
{
    Prefetch {
        tool: plan.tool(),
        args: plan.args(),
        value: fetch().await,
    }
}

/// Partial transcript in, optional prefetch out.
pub async fn prefetch<F, Fut>(partial: &str, fetch: F) -> Option<Prefetch>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Value>,
{
    let p = plan(partial)?;
    Some(run(&p, fetch).await)
}

/// True when a prefetch is still the right answer for the final transcript.
/// The caller must additionally compare `Prefetch::args` with the model's tool arguments.
pub fn still_valid(prefetch: &Prefetch, final_text: &str) -> bool {
    plan(final_text).is_some_and(|p| p.tool() == prefetch.tool && p.args() == prefetch.args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_only_read_only_weather() {
        assert_eq!(
            plan("What is the weather forecast for Benevento today?"),
            Some(ReadOnlyPlan::SkyObserve)
        );
        assert_eq!(
            plan("Quali sono le previsioni del tempo per Benevento oggi?"),
            Some(ReadOnlyPlan::SkyObserve)
        );
        for text in [
            "set a timer for ten minutes",
            "remind me about the weather tomorrow",
            "open the weather map",
            "check my GPU temperature",
            "switch to natural voice",
        ] {
            assert_eq!(plan(text), None, "{text}");
        }
    }

    #[test]
    fn prefetch_is_discarded_when_final_changes_the_request() {
        let p = Prefetch {
            tool: "sky_observe",
            args: json!({ "open_hub": false, "refresh": false }),
            value: json!({}),
        };
        assert!(still_valid(&p, "what is the weather forecast"));
        assert!(!still_valid(&p, "remind me about the weather forecast"));
        assert!(!still_valid(&p, "check my GPU"));
    }

    #[tokio::test]
    async fn run_calls_the_fetcher_once_and_tags_the_args() {
        let got = prefetch("weather forecast", || async { json!({ "ok": true }) }).await;
        let got = got.expect("weather plan");
        assert_eq!(got.tool, "sky_observe");
        assert_eq!(got.value, json!({ "ok": true }));
        assert!(prefetch("check my cpu", || async { json!({}) })
            .await
            .is_none());
    }
}

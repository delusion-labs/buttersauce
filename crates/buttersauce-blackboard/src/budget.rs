//! Working budgets — real counters with reset, not placeholders.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use buttersauce_events::{ButtersauceEvent, BudgetSpec};

#[derive(Debug)]
pub struct BudgetBook {
    specs: HashMap<String, BudgetSpec>,
    per_min_window_start: Instant,
}

impl BudgetBook {
    pub fn phase_a_defaults() -> Self {
        let mut specs = HashMap::new();
        for (name, limit) in [
            ("concurrent_jobs", 8u64),
            ("llm_calls_per_min", 30),
            ("pubsub_events_per_min", 4_000),
            ("leases_held", 16),
        ] {
            specs.insert(name.to_string(), BudgetSpec::new(name, limit));
        }
        Self {
            specs,
            per_min_window_start: Instant::now(),
        }
    }

    pub fn maybe_roll_minute_window(&mut self) {
        if self.per_min_window_start.elapsed() >= Duration::from_secs(60) {
            for (name, spec) in &mut self.specs {
                if name.ends_with("_per_min") {
                    spec.reset();
                }
            }
            self.per_min_window_start = Instant::now();
        }
    }

    pub fn try_consume(&mut self, name: &str, n: u64) -> Result<ButtersauceEvent, Box<ButtersauceEvent>> {
        self.maybe_roll_minute_window();
        let spec = self
            .specs
            .get_mut(name)
            .ok_or_else(|| Box::new(ButtersauceEvent::budget(name, 0, 0)))?;
        if spec.try_consume(n) {
            Ok(ButtersauceEvent::budget(&spec.name, spec.used, spec.limit))
        } else {
            Err(Box::new(ButtersauceEvent::budget(
                &spec.name, spec.used, spec.limit,
            )))
        }
    }

    pub fn reset(&mut self, name: Option<&str>) {
        match name {
            Some(n) => {
                if let Some(s) = self.specs.get_mut(n) {
                    s.reset();
                }
            }
            None => {
                for s in self.specs.values_mut() {
                    s.reset();
                }
            }
        }
    }

    pub fn snapshot_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        for (k, v) in &self.specs {
            map.insert(
                k.clone(),
                serde_json::json!({
                    "used": v.used,
                    "limit": v.limit,
                    "remaining": v.remaining(),
                    "ok": v.ok(),
                }),
            );
        }
        serde_json::Value::Object(map)
    }

    pub fn all_ok(&self) -> bool {
        self.specs.values().all(|s| s.ok())
    }

    pub fn events(&self) -> Vec<ButtersauceEvent> {
        self.specs
            .values()
            .map(|s| ButtersauceEvent::budget(&s.name, s.used, s.limit))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_enforce() {
        let mut b = BudgetBook::phase_a_defaults();
        for _ in 0..8 {
            assert!(b.try_consume("concurrent_jobs", 1).is_ok());
        }
        assert!(b.try_consume("concurrent_jobs", 1).is_err());
        b.reset(Some("concurrent_jobs"));
        assert!(b.try_consume("concurrent_jobs", 1).is_ok());
    }
}

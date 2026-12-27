//! Native LLM ProviderPool — full port of orchestrator.py (probe/rank/race/cascade).

pub mod orchestrate;
pub mod pool;

pub use pool::{ProviderPool, Tier};

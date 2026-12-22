//! Opt-in wall-clock checkpoints for the startup benchmark.
use std::{env, sync::OnceLock, time::Instant};

static START: OnceLock<Instant> = OnceLock::new();

pub fn init() {
    if env::var_os("QUIDOC_PROFILE").is_some() {
        let _ = START.set(Instant::now());
    }
}

pub fn mark(stage: &str) {
    if let Some(start) = START.get() {
        eprintln!(
            "quidoc profile {stage} {:.3}",
            start.elapsed().as_secs_f64() * 1e3
        );
    }
}

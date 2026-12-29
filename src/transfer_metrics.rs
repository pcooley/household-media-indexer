//! Cumulative operation wall time; overlapping spans must not be added as elapsed time.
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};
#[derive(Clone, Copy)]
#[repr(usize)]
pub enum Stage {
    Copy,
    Sync,
    Readback,
    Publish,
    Observe,
    Metadata,
    Record,
    Checkpoint,
}
const NAMES: [&str; 8] = [
    "copy-bytes",
    "copy-sync",
    "copy-readback",
    "copy-publish",
    "catalog-observe",
    "metadata-preserve",
    "verified-records",
    "job-checkpoint",
];
static NANOS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
static CALLS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
pub struct Span(Stage, Instant);
pub fn span(stage: Stage) -> Span {
    Span(stage, Instant::now())
}
impl Drop for Span {
    fn drop(&mut self) {
        let i = self.0 as usize;
        NANOS[i].fetch_add(
            self.1.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
        CALLS[i].fetch_add(1, Ordering::Relaxed);
    }
}
pub fn report() {
    for (i, name) in NAMES.iter().enumerate() {
        let calls = CALLS[i].load(Ordering::Relaxed);
        if calls > 0 {
            eprintln!(
                "Transfer timing: {name}: {calls} calls, {:.6} cumulative seconds",
                NANOS[i].load(Ordering::Relaxed) as f64 / 1e9
            );
        }
    }
}

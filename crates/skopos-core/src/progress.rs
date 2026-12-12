//! Rate limiting for progress events, shared by the managed tool downloads and the in-app
//! updates.

use std::time::{Duration, Instant};

/// Lets a progress event through at most once per `every`.
pub(crate) struct ProgressGate {
    every: Duration,
    last: Option<Instant>,
}

impl ProgressGate {
    pub(crate) fn new(every: Duration) -> Self {
        ProgressGate { every, last: None }
    }

    pub(crate) fn ready(&mut self, now: Instant) -> bool {
        if self
            .last
            .is_some_and(|last| now.duration_since(last) < self.every)
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_passes_at_most_once_per_interval() {
        let start = Instant::now();
        let mut gate = ProgressGate::new(Duration::from_millis(200));
        assert!(gate.ready(start));
        assert!(!gate.ready(start + Duration::from_millis(100)));
        assert!(gate.ready(start + Duration::from_millis(200)));
        assert!(!gate.ready(start + Duration::from_millis(250)));
    }
}

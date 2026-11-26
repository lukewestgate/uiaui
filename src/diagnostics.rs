use std::collections::VecDeque;
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug, Default)]
pub struct Timing {
    pub count: u64,
    pub total: Duration,
    pub max: Duration,
    pub last: Duration,
}

impl Timing {
    pub(crate) fn record(&mut self, duration: Duration) {
        self.count += 1;
        self.total += duration;
        self.max = self.max.max(duration);
        self.last = duration;
    }
}

#[derive(Clone, Debug, Default)]
pub struct Diagnostics {
    pub first_result: Option<Duration>,
    pub initial_coverage: Option<Duration>,
    pub last_update: Option<SystemTime>,
    pub search: Timing,
    pub scan_step: Timing,
    pub discovery: Timing,
    pub refresh: Timing,
    pub reconciliation: Timing,
    pub live: Timing,
    pub events: u64,
    pub elements_processed: u64,
    pub recent_errors: VecDeque<String>,
}

impl Diagnostics {
    pub(crate) fn error(&mut self, error: String) {
        if self.recent_errors.back() == Some(&error) {
            return;
        }
        if self.recent_errors.len() == 12 {
            self.recent_errors.pop_front();
        }
        self.recent_errors.push_back(error);
    }
}

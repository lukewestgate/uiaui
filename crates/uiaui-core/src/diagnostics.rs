use std::collections::VecDeque;
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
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
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Diagnostics {
    pub first_result: Option<Duration>,
    pub initial_coverage: Option<Duration>,
    pub last_update: Option<SystemTime>,
    pub last_reconciled: Option<SystemTime>,
    pub search: Timing,
    pub scan_step: Timing,
    pub discovery: Timing,
    pub refresh: Timing,
    pub reconciliation: Timing,
    pub live: Timing,
    pub events: u64,
    pub elements_processed: u64,
    pub recent_errors: VecDeque<String>,
    pub log: VecDeque<DiagnosticEvent>,
    next_log_id: u64,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DiagnosticEvent {
    pub id: u64,
    pub at: SystemTime,
    pub severity: &'static str,
    pub area: &'static str,
    pub message: String,
}

impl Diagnostics {
    pub(crate) fn error(&mut self, error: String) {
        if self.recent_errors.back() == Some(&error) {
            return;
        }
        let area = if error.contains("registration") {
            "Events"
        } else if error.starts_with("Branch") {
            "Discovery"
        } else if error.contains("target") || error.contains("window") {
            "Target"
        } else {
            "Inspection"
        };
        self.record("Error", area, error.clone());
        if self.recent_errors.len() == 12 {
            self.recent_errors.pop_front();
        }
        self.recent_errors.push_back(error);
    }

    pub(crate) fn record(&mut self, severity: &'static str, area: &'static str, message: String) {
        self.next_log_id += 1;
        if self.log.len() == 100 {
            self.log.pop_front();
        }
        self.log.push_back(DiagnosticEvent {
            id: self.next_log_id,
            at: SystemTime::now(),
            severity,
            area,
            message,
        });
    }
}

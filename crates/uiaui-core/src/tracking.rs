use crate::ElementId;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

pub(crate) type Properties = BTreeMap<String, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct WatchOptions {
    pub fields: Vec<String>,
    pub interval: Duration,
}

impl WatchOptions {
    pub fn new(fields: Vec<String>, interval: Option<Duration>) -> Result<Self, String> {
        let mut normalized = Vec::<String>::new();
        for field in fields {
            let field = field.trim();
            if field.is_empty() {
                return Err("Watch fields must be nonempty names separated by commas.".into());
            }
            let name = match field.to_ascii_lowercase().as_str() {
                "bounds" | "boundingrectangle" => "Bounds",
                "selected" | "selectionitempattern.isselected" => "Selected",
                "visible" => "Visible",
                _ => field,
            };
            if !normalized
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
            {
                normalized.push(name.into());
            }
        }
        let interval = interval.unwrap_or_else(|| {
            Duration::from_millis(if normalized.is_empty() { 1000 } else { 500 })
        });
        if interval < Duration::from_millis(100) || Instant::now().checked_add(interval).is_none() {
            return Err("Watch interval must be at least 100 ms and fit the system timer.".into());
        }
        Ok(Self {
            fields: normalized,
            interval,
        })
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct WatchInfo {
    pub element: ElementId,
    pub options: WatchOptions,
    pub available: bool,
    pub values: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PropertyChange {
    pub field: String,
    pub previous: Option<String>,
    pub current: Option<String>,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct WatchUpdate {
    pub element: ElementId,
    pub changes: Vec<PropertyChange>,
}

pub struct WatchStream {
    pub updates: mpsc::Receiver<WatchUpdate>,
    active: Arc<AtomicBool>,
}

impl WatchStream {
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
}

impl Drop for WatchStream {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

pub(crate) struct WatchPin {
    pub options: WatchOptions,
    pub next: Instant,
    pub highlight: bool,
    pub change: Option<Instant>,
    updates: mpsc::Sender<WatchUpdate>,
    active: Arc<AtomicBool>,
    baseline: Baseline,
}

impl WatchPin {
    pub fn new(options: WatchOptions, highlight: bool) -> (Self, WatchStream) {
        let (updates, receive) = mpsc::channel();
        let active = Arc::new(AtomicBool::new(true));
        (
            Self {
                options,
                next: Instant::now(),
                highlight,
                change: None,
                updates,
                active: Arc::clone(&active),
                baseline: Baseline::default(),
            },
            WatchStream {
                updates: receive,
                active,
            },
        )
    }

    pub fn observe(&mut self, element: ElementId, sample: Option<Properties>) -> (bool, bool) {
        self.next = Instant::now() + self.options.interval;
        let changes = self.baseline.observe(sample);
        let changed = changes.iter().any(|change| change.field != "Availability");
        let active =
            changes.is_empty() || self.updates.send(WatchUpdate { element, changes }).is_ok();
        (active, active && changed)
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn info(&self, element: ElementId) -> WatchInfo {
        WatchInfo {
            element,
            options: self.options.clone(),
            available: self.baseline.available.unwrap_or(false),
            values: self.baseline.last_properties.clone().unwrap_or_default(),
        }
    }
}

impl Drop for WatchPin {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

#[derive(Default)]
struct Baseline {
    available: Option<bool>,
    last_properties: Option<Properties>,
}

impl Baseline {
    fn observe(&mut self, sample: Option<Properties>) -> Vec<PropertyChange> {
        let mut changes = Vec::new();
        let available = sample.is_some();
        let previous_availability = self.available.replace(available);
        if let Some(previous) = previous_availability
            && previous != available
        {
            let label = |value| Some(if value { "available" } else { "unavailable" }.into());
            changes.push(PropertyChange {
                field: "Availability".into(),
                previous: label(previous),
                current: label(available),
            });
        }
        if let Some(current) = sample
            && let Some(previous) = self
                .last_properties
                .replace(current)
                .or_else(|| (previous_availability == Some(false)).then(Properties::new))
        {
            let current = self.last_properties.as_ref().unwrap();
            for (field, old) in &previous {
                let new = current.get(field);
                if new != Some(old) {
                    changes.push(PropertyChange {
                        field: field.clone(),
                        previous: Some(old.clone()),
                        current: new.cloned(),
                    });
                }
            }
            for (field, new) in current
                .iter()
                .filter(|(field, _)| !previous.contains_key(*field))
            {
                changes.push(PropertyChange {
                    field: field.clone(),
                    previous: None,
                    current: Some(new.clone()),
                });
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(fields: &[(&str, &str)]) -> Option<Properties> {
        Some(
            fields
                .iter()
                .map(|&(name, value)| (name.into(), value.into()))
                .collect(),
        )
    }

    #[test]
    fn reports_only_changed_values_and_availability_transitions() {
        let mut baseline = Baseline::default();
        let a = sample(&[
            ("Bounds", "10,20"),
            ("Name", "Editor"),
            ("Selected", "false"),
        ]);
        assert!(baseline.observe(a.clone()).is_empty());
        assert!(baseline.observe(a).is_empty());
        let b = sample(&[
            ("Bounds", "30,40"),
            ("Selected", "true"),
            ("Visible", "true"),
        ]);
        let changes = baseline.observe(b.clone());
        assert_eq!(
            changes
                .iter()
                .map(|change| change.field.as_str())
                .collect::<Vec<_>>(),
            ["Bounds", "Name", "Selected", "Visible"]
        );
        assert_eq!(changes[1].current, None);
        assert_eq!(
            baseline.observe(None)[0].current.as_deref(),
            Some("unavailable")
        );
        assert!(baseline.observe(None).is_empty());
        assert_eq!(baseline.observe(b)[0].current.as_deref(), Some("available"));
    }

    #[test]
    fn first_available_sample_after_an_error_supplies_all_values() {
        let mut baseline = Baseline::default();
        assert!(baseline.observe(None).is_empty());
        let changes = baseline.observe(sample(&[
            ("Name", "Editor"),
            ("ValuePattern.Value", "Draft"),
        ]));
        assert_eq!(changes[0].field, "Availability");
        assert_eq!(changes[0].current.as_deref(), Some("available"));
        assert_eq!(changes[1].current.as_deref(), Some("Editor"));
        assert_eq!(changes[2].current.as_deref(), Some("Draft"));
    }

    #[test]
    fn canonicalizes_fields_and_sets_a_default_for_each_sampling_mode() {
        let options = WatchOptions::new(
            vec![
                "bounds".into(),
                "BoundingRectangle".into(),
                "Selected".into(),
            ],
            None,
        )
        .unwrap();
        assert_eq!(options.fields, ["Bounds", "Selected"]);
        assert_eq!(options.interval, Duration::from_millis(500));
        assert_eq!(
            WatchOptions::new(Vec::new(), None).unwrap().interval,
            Duration::from_secs(1)
        );
        assert!(WatchOptions::new(Vec::new(), Some(Duration::from_millis(99))).is_err());
    }
}

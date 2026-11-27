use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Priority {
    Explicit,
    Dirty,
    Discovery,
    Reconcile,
}

struct Job {
    priority: Priority,
    ready: Instant,
    order: u64,
}

#[derive(Default)]
pub(crate) struct Scheduler {
    jobs: BTreeMap<u64, Job>,
    next_order: u64,
}

impl Scheduler {
    pub fn schedule(&mut self, key: u64, priority: Priority, ready: Instant) {
        self.jobs
            .entry(key)
            .and_modify(|job| {
                job.priority = job.priority.min(priority);
                job.ready = job.ready.min(ready);
            })
            .or_insert_with(|| {
                self.next_order += 1;
                Job {
                    priority,
                    ready,
                    order: self.next_order,
                }
            });
    }

    #[cfg(test)]
    pub fn pop(&mut self, now: Instant, oldest_first: bool) -> Option<(u64, Priority)> {
        self.pop_allowed(now, oldest_first, false)
    }

    pub fn pop_allowed(
        &mut self,
        now: Instant,
        oldest_first: bool,
        paused: bool,
    ) -> Option<(u64, Priority)> {
        let key = *self
            .jobs
            .iter()
            .filter(|(_, job)| job.ready <= now && (!paused || job.priority == Priority::Explicit))
            .min_by_key(|(_, job)| {
                (
                    if oldest_first {
                        Priority::Dirty
                    } else {
                        job.priority
                    },
                    job.order,
                )
            })?
            .0;
        Some((key, self.jobs.remove(&key).unwrap().priority))
    }

    pub fn remove(&mut self, key: u64) {
        self.jobs.remove(&key);
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_scheduler_runs_explicit_refresh_and_keeps_background_work() {
        let now = Instant::now();
        let mut scheduler = Scheduler::default();
        scheduler.schedule(1, Priority::Dirty, now);
        scheduler.schedule(2, Priority::Discovery, now);
        scheduler.schedule(3, Priority::Reconcile, now);
        assert_eq!(scheduler.pop_allowed(now, false, true), None);

        scheduler.schedule(2, Priority::Explicit, now);
        assert_eq!(
            scheduler.pop_allowed(now, false, true),
            Some((2, Priority::Explicit))
        );
        assert_eq!(scheduler.pop_allowed(now, false, true), None);
        assert_eq!(scheduler.pop(now, false), Some((1, Priority::Dirty)));
        assert_eq!(scheduler.pop(now, false), Some((3, Priority::Reconcile)));
    }

    #[test]
    fn coalesces_hints_and_can_pick_an_older_background_job() {
        let now = Instant::now();
        let mut scheduler = Scheduler::default();
        scheduler.schedule(1, Priority::Reconcile, now);
        scheduler.schedule(2, Priority::Dirty, now);
        scheduler.schedule(2, Priority::Discovery, now);
        assert_eq!(scheduler.len(), 2);
        assert_eq!(scheduler.pop(now, false), Some((2, Priority::Dirty)));
        scheduler.schedule(3, Priority::Discovery, now);
        assert_eq!(scheduler.pop(now, true), Some((1, Priority::Reconcile)));
        scheduler.remove(3);
        assert_eq!(scheduler.len(), 0);
    }
}

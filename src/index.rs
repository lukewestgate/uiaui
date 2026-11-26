use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;

pub type ElementId = u64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    pub id: ElementId,
    pub parent: Option<ElementId>,
    pub window: ElementId,
    pub name: Option<String>,
    pub automation_id: Option<String>,
    pub control_type: Option<String>,
    pub discovered_at: SystemTime,
    pub validated_at: Option<SystemTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    Indexed,
    Stale,
}

#[derive(Debug)]
pub struct Results {
    pub rows: Vec<(Arc<Element>, Freshness)>,
    pub total: usize,
}

#[derive(Default)]
struct Data {
    rows: BTreeMap<ElementId, Arc<Element>>,
    stale: HashSet<ElementId>,
    disconnected: bool,
}

impl Data {
    fn freshness(&self, mut cursor: Option<ElementId>) -> Freshness {
        if self.disconnected {
            return Freshness::Stale;
        }
        while let Some(id) = cursor {
            if self.stale.contains(&id) {
                return Freshness::Stale;
            }
            cursor = self.rows.get(&id).and_then(|row| row.parent);
        }
        Freshness::Indexed
    }
}

#[derive(Clone, Default)]
pub struct Index(Arc<RwLock<Data>>);

impl Index {
    pub fn len(&self) -> usize {
        self.0.read().unwrap().rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn element(&self, id: ElementId) -> Option<Arc<Element>> {
        self.0.read().unwrap().rows.get(&id).cloned()
    }

    pub fn entry(&self, id: ElementId) -> Option<(Arc<Element>, Freshness)> {
        let data = self.0.read().unwrap();
        Some((data.rows.get(&id)?.clone(), data.freshness(Some(id))))
    }

    pub fn children(&self, parent: Option<ElementId>) -> Results {
        let rows = self
            .snapshot()
            .into_iter()
            .filter(|(row, _)| row.parent == parent)
            .collect::<Vec<_>>();
        Results {
            total: rows.len(),
            rows,
        }
    }

    pub fn search(&self, query: &str) -> Results {
        let query = query.trim();
        let folded = query.to_lowercase();
        let fuzzy = Atom::new(
            query,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
            false,
        );
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut utf32 = Vec::new();
        let mut matches = Vec::new();
        for (row, state) in self.snapshot() {
            let mut score = query.is_empty().then_some((0, 0));
            for (text, exact) in [(row.name.as_deref(), 4), (row.automation_id.as_deref(), 5)] {
                let Some(text) = text.filter(|text| !text.is_empty() && !query.is_empty()) else {
                    continue;
                };
                let text_folded = text.to_lowercase();
                let candidate = if text_folded == folded {
                    Some((exact, 0))
                } else if text_folded.starts_with(&folded) {
                    Some((3, 0))
                } else if text_folded.contains(&folded) {
                    Some((2, 0))
                } else {
                    fuzzy
                        .score(Utf32Str::new(text, &mut utf32), &mut matcher)
                        .map(|score| (1, score))
                };
                score = score.max(candidate);
            }
            if let Some(score) = score {
                matches.push((score, row, state));
            }
        }
        matches.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
        Results {
            total: matches.len(),
            rows: matches
                .into_iter()
                .map(|(_, row, state)| (row, state))
                .collect(),
        }
    }

    pub(crate) fn snapshot(&self) -> Vec<(Arc<Element>, Freshness)> {
        let data = self.0.read().unwrap();
        data.rows
            .values()
            .map(|row| (Arc::clone(row), data.freshness(Some(row.id))))
            .collect()
    }

    pub(crate) fn publish(&self, rows: impl IntoIterator<Item = Element>) {
        let mut data = self.0.write().unwrap();
        for row in rows {
            data.rows.insert(row.id, Arc::new(row));
        }
    }

    pub(crate) fn mark_stale(&self, branch: ElementId) {
        self.0.write().unwrap().stale.insert(branch);
    }

    pub(crate) fn disconnect(&self) {
        self.0.write().unwrap().disconnected = true;
    }

    pub(crate) fn replace_branch(
        &self,
        branch: ElementId,
        rows: Vec<Element>,
        keep_stale: bool,
    ) -> Vec<ElementId> {
        let mut data = self.0.write().unwrap();
        let mut children = BTreeMap::<_, Vec<_>>::new();
        for row in data.rows.values() {
            if let Some(parent) = row.parent {
                children.entry(parent).or_default().push(row.id);
            }
        }
        let keep: HashSet<_> = rows.iter().map(|row| row.id).collect();
        let mut removed = Vec::new();
        let mut todo = vec![branch];
        while let Some(id) = todo.pop() {
            todo.extend(children.remove(&id).unwrap_or_default());
            if !keep.contains(&id) && data.rows.remove(&id).is_some() {
                data.stale.remove(&id);
                removed.push(id);
            }
        }
        for row in rows {
            data.rows.insert(row.id, Arc::new(row));
        }
        if !keep_stale {
            data.stale.remove(&branch);
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: ElementId, parent: Option<ElementId>, name: &str, automation_id: &str) -> Element {
        Element {
            id,
            parent,
            window: 1,
            name: Some(name.into()),
            automation_id: Some(automation_id.into()),
            control_type: None,
            discovered_at: SystemTime::UNIX_EPOCH,
            validated_at: None,
        }
    }

    #[test]
    fn exact_id_then_exact_name_then_prefix_substring_and_fuzzy() {
        let index = Index::default();
        index.publish([
            row(1, None, "A B C", ""),
            row(2, None, "xABC", ""),
            row(3, None, "ABC extra", ""),
            row(4, None, "ABC", ""),
            row(5, None, "ignored", "abc"),
        ]);
        let results = index.search("abc");
        assert_eq!(
            results
                .rows
                .into_iter()
                .map(|(row, _)| row.id)
                .collect::<Vec<_>>(),
            [5, 4, 3, 2, 1]
        );
    }

    #[test]
    fn stale_data_survives_until_successful_branch_replacement() {
        let index = Index::default();
        index.publish([row(1, None, "root", ""), row(2, Some(1), "old", "")]);
        index.mark_stale(1);
        assert_eq!(index.search("old").rows[0].1, Freshness::Stale);
        assert_eq!(
            index.replace_branch(
                1,
                vec![row(1, None, "root", ""), row(3, Some(1), "new", "")],
                false,
            ),
            [2]
        );
        assert_eq!(index.search("old").total, 0);
        assert_eq!(index.search("new").rows[0].1, Freshness::Indexed);
        index.disconnect();
        assert_eq!(index.search("new").rows[0].1, Freshness::Stale);
    }
}

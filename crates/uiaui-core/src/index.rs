use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;

pub type ElementId = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchFilter<'a> {
    pub aid: Option<&'a str>,
    pub name: Option<&'a str>,
    pub control_type: Option<&'a str>,
    pub exact: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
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
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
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
    revision: u64,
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
    pub fn revision(&self) -> u64 {
        self.0.read().unwrap().revision
    }
    pub fn len(&self) -> usize {
        self.0.read().unwrap().rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn element(&self, id: ElementId) -> Option<Arc<Element>> {
        self.0.read().unwrap().rows.get(&id).cloned()
    }

    #[cfg(windows)]
    pub(crate) fn element_path(&self, id: ElementId) -> Option<Vec<Arc<Element>>> {
        let data = self.0.read().unwrap();
        let mut path = Vec::new();
        let mut cursor = Some(id);
        while let Some(id) = cursor {
            let row = data.rows.get(&id)?;
            cursor = row.parent;
            path.push(Arc::clone(row));
        }
        path.reverse();
        Some(path)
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
        self.search_with(query, SearchFilter::default())
    }

    pub fn search_with(&self, query: &str, filter: SearchFilter<'_>) -> Results {
        let query = Term::new(query.trim(), filter.exact);
        let aid = filter.aid.map(|value| Term::new(value, filter.exact));
        let name = filter.name.map(|value| Term::new(value, filter.exact));
        let control_type = filter.control_type.map(str::to_lowercase);
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut utf32 = Vec::new();
        let mut matches = Vec::new();
        for (row, state) in self.snapshot() {
            if control_type.as_ref().is_some_and(|expected| {
                row.control_type
                    .as_deref()
                    .is_none_or(|actual| actual.to_lowercase() != *expected)
            }) {
                continue;
            }
            let mut score =
                |term: &Term, text, exact| term.score(text, exact, &mut matcher, &mut utf32);
            let aid_score = aid.as_ref().map_or(Some((0, 0)), |term| {
                score(term, row.automation_id.as_deref(), 5)
            });
            let name_score = name
                .as_ref()
                .map_or(Some((0, 0)), |term| score(term, row.name.as_deref(), 4));
            let Some(aid_score) = aid_score else { continue };
            let Some(name_score) = name_score else {
                continue;
            };
            let query_score = if query.folded.is_empty() {
                Some((0, 0))
            } else {
                score(&query, row.name.as_deref(), 4).max(score(
                    &query,
                    row.automation_id.as_deref(),
                    5,
                ))
            };
            if let Some(query_score) = query_score {
                matches.push(((query_score, aid_score, name_score), row, state));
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
            data.revision = data.revision.wrapping_add(1);
        }
    }

    pub(crate) fn mark_stale(&self, branch: ElementId) {
        let mut data = self.0.write().unwrap();
        if data.stale.insert(branch) {
            data.revision = data.revision.wrapping_add(1);
        }
    }

    pub(crate) fn disconnect(&self) {
        let mut data = self.0.write().unwrap();
        data.disconnected = true;
        data.revision = data.revision.wrapping_add(1);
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
        data.revision = data.revision.wrapping_add(1);
        removed
    }
}

struct Term {
    folded: String,
    fuzzy: Option<Atom>,
}

impl Term {
    fn new(query: &str, exact: bool) -> Self {
        Self {
            folded: query.to_lowercase(),
            fuzzy: (!exact && !query.is_empty()).then(|| {
                Atom::new(
                    query,
                    CaseMatching::Ignore,
                    Normalization::Smart,
                    AtomKind::Fuzzy,
                    false,
                )
            }),
        }
    }

    fn score(
        &self,
        text: Option<&str>,
        exact: u8,
        matcher: &mut Matcher,
        utf32: &mut Vec<char>,
    ) -> Option<(u8, u16)> {
        let text = text.filter(|text| !text.is_empty())?;
        let folded = text.to_lowercase();
        if folded == self.folded {
            return Some((exact, 0));
        }
        let fuzzy = self.fuzzy.as_ref()?;
        if folded.starts_with(&self.folded) {
            Some((3, 0))
        } else if folded.contains(&self.folded) {
            Some((2, 0))
        } else {
            fuzzy
                .score(Utf32Str::new(text, utf32), matcher)
                .map(|score| (1, score))
        }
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

    #[cfg(windows)]
    #[test]
    fn element_path_follows_the_indexed_parents_from_the_root() {
        let index = Index::default();
        index.publish([
            row(10, None, "window", ""),
            row(3, Some(10), "branch", ""),
            row(2, Some(3), "element", ""),
            row(5, Some(10), "sibling", ""),
        ]);
        let path = index.element_path(2).unwrap();
        assert_eq!(
            path.iter().map(|row| row.id).collect::<Vec<_>>(),
            [10, 3, 2]
        );
        assert!(index.element_path(4).is_none());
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

    #[test]
    fn field_filters_intersect_and_exact_preserves_duplicate_matches() {
        let typed = |id, name, automation_id, kind: &str| {
            let mut row = row(id, None, name, automation_id);
            row.control_type = Some(kind.into());
            row
        };
        let index = Index::default();
        index.publish([
            typed(1, "Save", "SaveButton", "Button"),
            typed(2, "Save", "savebutton", "Button"),
            typed(3, "SaveButton", "OtherId", "Button"),
            typed(4, "Save", "SaveButton", "Edit"),
            typed(5, "Save as", "SaveButton", "Button"),
        ]);
        let filter = SearchFilter {
            aid: Some("SAVEBUTTON"),
            name: Some("save"),
            control_type: Some("button"),
            exact: true,
        };
        let ids = |results: Results| {
            results
                .rows
                .into_iter()
                .map(|(row, _)| row.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(index.search_with("", filter)), [1, 2]);
        assert_eq!(
            ids(index.search_with(
                "",
                SearchFilter {
                    exact: false,
                    ..filter
                }
            )),
            [1, 2, 5]
        );
        assert!(ids(index.search_with("OtherId", filter)).is_empty());
        assert!(
            ids(index.search_with(
                "",
                SearchFilter {
                    control_type: Some("But"),
                    ..filter
                }
            ))
            .is_empty()
        );
    }
}

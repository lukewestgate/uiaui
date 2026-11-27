use crate::{Element, Results};
use std::cmp::Ordering;
use windows::Win32::Globalization::{
    CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN, CompareStringEx, NORM_IGNORECASE,
    NORM_IGNORENONSPACE, SORT_DIGITSASNUMBERS,
};
use windows::core::PCWSTR;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum SearchOrder {
    #[default]
    Relevance,
    Name,
    #[cfg_attr(feature = "serde", serde(rename = "aid"))]
    AutomationId,
    #[cfg_attr(feature = "serde", serde(rename = "type"))]
    ControlType,
}

impl Results {
    pub fn sort(&mut self, order: SearchOrder) {
        let label: fn(&Element) -> &str = match order {
            SearchOrder::Relevance => return,
            SearchOrder::Name => |row| {
                row.name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .or_else(|| row.automation_id.as_deref().filter(|id| !id.is_empty()))
                    .unwrap_or("Unnamed element")
            },
            SearchOrder::AutomationId => |row| row.automation_id.as_deref().unwrap_or_default(),
            SearchOrder::ControlType => |row| row.control_type.as_deref().unwrap_or_default(),
        };
        self.rows
            .sort_by_cached_key(|(row, _)| (SortText(label(row).encode_utf16().collect()), row.id));
    }
}

struct SortText(Vec<u16>);

impl Ord for SortText {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.0.is_empty() || other.0.is_empty() {
            return self.0.cmp(&other.0);
        }
        // The null locale name uses the user's Windows locale.
        let result = unsafe {
            CompareStringEx(
                PCWSTR::null(),
                NORM_IGNORECASE | NORM_IGNORENONSPACE | SORT_DIGITSASNUMBERS,
                &self.0,
                &other.0,
                None,
                None,
                None,
            )
        };
        match result {
            CSTR_LESS_THAN => Ordering::Less,
            CSTR_EQUAL => Ordering::Equal,
            CSTR_GREATER_THAN => Ordering::Greater,
            _ => self.0.cmp(&other.0),
        }
    }
}

impl PartialOrd for SortText {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for SortText {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for SortText {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Freshness, Visibility};
    use std::{sync::Arc, time::SystemTime};

    #[test]
    fn orders_search_results_by_field_with_numeric_order_and_id_ties() {
        let row = |id, name: Option<&str>, aid: &str, kind: &str| {
            (
                Arc::new(Element {
                    id,
                    parent: None,
                    window: id,
                    name: name.map(str::to_owned),
                    automation_id: Some(aid.into()),
                    control_type: Some(kind.into()),
                    visibility: Visibility::Unknown,
                    discovered_at: SystemTime::UNIX_EPOCH,
                    validated_at: None,
                }),
                Freshness::Indexed,
            )
        };
        let mut results = Results {
            rows: vec![
                row(5, Some("Item 10"), "A", "Text"),
                row(4, None, "Item 2", "Button"),
                row(3, Some("item 2"), "Z", "Button"),
            ],
            total: 3,
        };
        let ids = |results: &Results| {
            results
                .rows
                .iter()
                .map(|(row, _)| row.id)
                .collect::<Vec<_>>()
        };
        results.sort(SearchOrder::Relevance);
        assert_eq!(ids(&results), [5, 4, 3]);
        results.sort(SearchOrder::Name);
        assert_eq!(ids(&results), [3, 4, 5]);
        results.sort(SearchOrder::AutomationId);
        assert_eq!(ids(&results), [5, 4, 3]);
        results.sort(SearchOrder::ControlType);
        assert_eq!(ids(&results), [3, 4, 5]);
    }
}

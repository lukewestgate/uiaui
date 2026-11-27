mod index;
mod scheduler;

pub use index::{
    Element, ElementId, Freshness, FreshnessFilter, Index, Results, SearchFilter, Visibility,
};

#[cfg(windows)]
mod backend;
#[cfg(windows)]
mod diagnostics;
#[cfg(windows)]
mod picker;
#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod search_order;
#[cfg(windows)]
mod tracking;

#[cfg(windows)]
pub use backend::{
    Backend, Config, Connection, Highlights, Inspection, LiveReply, Request, Session, Status,
    TreeView,
};
#[cfg(windows)]
pub use diagnostics::{DiagnosticEvent, Diagnostics, Timing};
#[cfg(windows)]
pub use picker::{Picker, PickerEvent, PickerMode};
#[cfg(windows)]
pub use platform::overlay::OverlayStyle;
#[cfg(windows)]
pub use platform::{Scope, Target};
#[cfg(windows)]
pub use search_order::SearchOrder;
#[cfg(windows)]
pub use tracking::{PropertyChange, WatchInfo, WatchOptions, WatchStream, WatchUpdate};

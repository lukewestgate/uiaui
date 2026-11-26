mod index;
mod scheduler;

pub use index::{Element, ElementId, Freshness, Index, Results, SearchFilter};

#[cfg(windows)]
mod backend;
#[cfg(windows)]
mod diagnostics;
#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod tracking;

#[cfg(windows)]
pub use backend::{
    Backend, Config, Connection, Highlights, Inspection, LiveReply, Request, Session, Status,
};
#[cfg(windows)]
pub use diagnostics::{Diagnostics, Timing};
#[cfg(windows)]
pub use platform::{Scope, Target};
#[cfg(windows)]
pub use tracking::{PropertyChange, WatchInfo, WatchOptions, WatchStream, WatchUpdate};

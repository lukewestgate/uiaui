mod index;
mod scheduler;

pub use index::{Element, ElementId, Freshness, Index, Results};

#[cfg(windows)]
mod backend;
#[cfg(windows)]
mod diagnostics;
#[cfg(windows)]
mod platform;

#[cfg(windows)]
pub use backend::{Backend, Config, Connection, Inspection, LiveReply, Request, Session, Status};
#[cfg(windows)]
pub use diagnostics::{Diagnostics, Timing};
#[cfg(windows)]
pub use platform::{Scope, Target};

use crate::picker::{PickerHit, PickerPoint};
use crate::platform::overlay::{self, Mark, Overlay, OverlayStyle, Selection};
use crate::platform::{self, Automation, Target};
use crate::scheduler::{Priority, Scheduler};
use crate::target_spec::{Match, TargetSpec};
use crate::tracking::{Properties, WatchPin};
use crate::{
    Diagnostics, Element, ElementId, Freshness, Index, Results, SearchFilter, Visibility,
    WatchInfo, WatchOptions, WatchStream,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uiautomation::UIElement;

type Res<T> = Result<T, String>;
const WINDOW_POLL: Duration = Duration::from_secs(2);
const EVENT_DELAY: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub reconcile_min: Duration,
    pub reconcile_max: Duration,
    pub tree_view: TreeView,
    pub background: bool,
    pub events: bool,
    /// Wait for the target to reopen and reattach to it when it closes.
    pub reconnect: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum TreeView {
    #[default]
    Raw,
    Control,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            reconcile_min: Duration::from_secs(10),
            reconcile_max: Duration::from_secs(120),
            tree_view: TreeView::Raw,
            background: true,
            events: true,
            reconnect: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum Connection {
    Indexing,
    Refreshing,
    Current,
    /// The target closed and the session is waiting for it to reopen.
    Waiting,
    Unavailable,
    Detached,
}

impl Connection {
    /// Whether the session is connected to a running target.
    pub fn is_live(self) -> bool {
        !matches!(self, Self::Waiting | Self::Unavailable | Self::Detached)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Status {
    pub connection: Connection,
    pub partial: bool,
    pub indexed: usize,
    pub pending: usize,
    pub error: Option<String>,
    pub event_warning: bool,
    pub paused: bool,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Inspection {
    pub element: Element,
    pub properties: Vec<(String, String)>,
    pub patterns: Vec<String>,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(
    feature = "serde",
    serde(tag = "kind", content = "data", rename_all = "camelCase")
)]
pub enum LiveReply {
    Inspection(Inspection),
    RefreshQueued,
    Highlighted(Highlights),
    Watching(WatchInfo),
    Watches(Vec<WatchInfo>),
    Unwatched(usize),
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Highlights {
    pub visible_for: Duration,
    pub held: bool,
    pub shown: Vec<ElementId>,
    pub skipped: Vec<(ElementId, String)>,
}

pub struct Request {
    pub id: u64,
    pub session: u64,
    pub reply: mpsc::Receiver<Res<LiveReply>>,
}

#[derive(Clone)]
pub struct Session(Arc<SessionData>);

struct SessionData {
    id: u64,
    target: Target,
    index: Index,
    status: Mutex<Status>,
    diagnostics: Mutex<Diagnostics>,
    highlight_status: Mutex<BTreeMap<ElementId, String>>,
    attached_at: Instant,
    config: Config,
    successor: Mutex<Option<Session>>,
}

impl Session {
    fn new(id: u64, target: Target, config: Config) -> Self {
        Self(Arc::new(SessionData {
            id,
            target,
            index: Index::default(),
            status: Mutex::new(Status {
                connection: Connection::Indexing,
                partial: true,
                indexed: 0,
                pending: 0,
                error: None,
                event_warning: false,
                paused: !config.background,
            }),
            diagnostics: Mutex::new(Diagnostics::default()),
            highlight_status: Mutex::new(BTreeMap::new()),
            attached_at: Instant::now(),
            config,
            successor: Mutex::new(None),
        }))
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }
    pub fn target(&self) -> &Target {
        &self.0.target
    }
    pub fn search(&self, query: &str) -> Results {
        self.search_with(query, SearchFilter::default())
    }

    pub fn search_with(&self, query: &str, filter: SearchFilter<'_>) -> Results {
        let started = Instant::now();
        let results = self.0.index.search_with(query, filter);
        self.0
            .diagnostics
            .lock()
            .unwrap()
            .search
            .record(started.elapsed());
        results
    }
    pub fn children(&self, parent: Option<ElementId>) -> Results {
        self.0.index.children(parent)
    }

    pub fn snapshot(&self) -> Vec<(Arc<Element>, Freshness)> {
        self.0.index.snapshot()
    }
    pub fn revision(&self) -> u64 {
        self.0.index.revision()
    }
    pub fn element(&self, id: ElementId) -> Option<Arc<Element>> {
        self.0.index.element(id)
    }

    pub fn element_path(&self, id: ElementId) -> Option<Vec<Arc<Element>>> {
        self.0.index.element_path(id)
    }

    pub fn entry(&self, id: ElementId) -> Option<(Arc<Element>, Freshness)> {
        self.0.index.entry(id)
    }

    pub fn status(&self) -> Status {
        let mut status = self.0.status.lock().unwrap().clone();
        status.indexed = self.0.index.len();
        status
    }

    pub fn diagnostics(&self) -> Diagnostics {
        self.0.diagnostics.lock().unwrap().clone()
    }

    pub fn highlight_status(&self) -> BTreeMap<ElementId, String> {
        self.0.highlight_status.lock().unwrap().clone()
    }

    pub fn last_update(&self) -> Option<SystemTime> {
        self.0.diagnostics.lock().unwrap().last_update
    }

    /// The session that replaced this one after its target reopened.
    pub fn successor(&self) -> Option<Session> {
        self.0.successor.lock().unwrap().clone()
    }

    fn error(&self, error: impl Into<String>) {
        self.0.diagnostics.lock().unwrap().error(error.into());
    }

    fn close(&self, state: Connection, error: Option<String>) {
        if let Some(error) = &error {
            self.error(error.clone());
        }
        let mut status = self.0.status.lock().unwrap();
        if status.connection == Connection::Detached {
            return;
        }
        self.0.index.disconnect();
        status.connection = state;
        status.partial = true;
        status.pending = 0;
        status.error = error;
    }
}

enum Operation {
    Inspect(ElementId, bool),
    Refresh(Option<ElementId>),
    Highlight(Vec<ElementId>, u64, bool),
    Watch(ElementId, WatchPin),
    Watches,
    Unwatch(Option<ElementId>),
}

enum Command {
    Attach(Session),
    Detach,
    Configure(Config),
    Selection(u64),
    Pick(u64, PickerPoint, bool, mpsc::Sender<Res<Option<PickerHit>>>),
    Live(u64, Operation, mpsc::Sender<Res<LiveReply>>),
    Shutdown,
}

pub struct Backend {
    sender: mpsc::Sender<Command>,
    next_request: Arc<AtomicU64>,
    session: Option<Session>,
    config: Config,
    overlay: Overlay,
}

impl Backend {
    pub fn new() -> Res<Self> {
        Self::with_config(Config::default())
    }

    pub fn with_config(config: Config) -> Res<Self> {
        validate_config(config)?;
        let (sender, receiver) = mpsc::channel();
        let overlay = Overlay::new()?;
        let renderer = overlay.clone();
        let next_request = Arc::new(AtomicU64::new(1));
        let ids = Arc::clone(&next_request);
        thread::Builder::new()
            .name("uia-mta".into())
            .spawn(move || run(receiver, &renderer, &ids))
            .map_err(|error| format!("Starting UIA worker: {error}"))?;
        Ok(Self {
            sender,
            next_request,
            session: None,
            config,
            overlay,
        })
    }

    pub fn targets(&self) -> Res<Vec<Target>> {
        platform::targets()
    }

    /// Finds the running target that `spec` describes.
    pub fn resolve(&self, spec: &TargetSpec) -> Res<Match<Target>> {
        Ok(spec.resolve(platform::targets()?, Target::spec))
    }

    /// Adopts the session that replaced the current one after its target
    /// reopened. Call this periodically; it returns the new session once.
    pub fn poll_reattach(&mut self) -> Option<Session> {
        let mut next = self.session.as_ref()?.successor()?;
        while let Some(later) = next.successor() {
            next = later;
        }
        self.overlay.clear();
        self.overlay.watch_session(next.id());
        self.picker_preview(None);
        self.session = Some(next.clone());
        Some(next)
    }
    pub fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    pub fn tree_view(&self) -> TreeView {
        self.session
            .as_ref()
            .map_or(self.config.tree_view, |session| session.0.config.tree_view)
    }

    pub fn config(&self) -> Config {
        self.config
    }

    pub fn configure(&mut self, config: Config) -> Res<()> {
        validate_config(config)?;
        if let Some(session) = self.session()
            && session.0.config.tree_view == config.tree_view
        {
            self.send(Command::Configure(config))?;
        }
        self.config = config;
        Ok(())
    }

    pub fn overlay_style(&self, style: OverlayStyle) {
        self.overlay.set_style(style);
    }

    pub(crate) fn picker_preview(&self, bounds: Option<Bounds>) {
        self.overlay.picker_preview(bounds);
    }

    pub(crate) fn pick_element(
        &self,
        session: u64,
        point: PickerPoint,
        refresh: bool,
    ) -> Res<mpsc::Receiver<Res<Option<PickerHit>>>> {
        let (sender, receiver) = mpsc::channel();
        self.send(Command::Pick(session, point, refresh, sender))?;
        Ok(receiver)
    }

    pub fn attach(&mut self, target: Target) -> Res<Session> {
        let session = Session::new(
            self.next_request.fetch_add(1, Ordering::Relaxed),
            target,
            self.config,
        );
        self.send(Command::Attach(session.clone()))?;
        if let Some(old) = &self.session {
            old.close(Connection::Detached, None);
        }
        self.overlay.clear();
        self.overlay.watch_session(session.id());
        self.picker_preview(None);
        self.session = Some(session.clone());
        Ok(session)
    }

    pub fn detach(&mut self) -> Res<()> {
        self.overlay.clear();
        self.overlay.watch_session(0);
        self.picker_preview(None);
        if let Some(old) = self.session.take() {
            old.close(Connection::Detached, None);
        }
        self.send(Command::Detach)
    }

    pub fn inspect(&self, id: ElementId, details: bool) -> Res<Request> {
        self.request(Operation::Inspect(id, details))
    }

    pub fn refresh(&self, id: Option<ElementId>) -> Res<Request> {
        self.request(Operation::Refresh(id))
    }

    pub fn highlight(&self, id: ElementId) -> Res<Request> {
        self.highlight_many(vec![id])
    }

    pub fn highlight_many(&self, ids: Vec<ElementId>) -> Res<Request> {
        self.start_highlight(ids, false)
    }

    pub fn hold_highlight(&self, ids: Vec<ElementId>) -> Res<Request> {
        self.start_highlight(ids, true)
    }

    fn start_highlight(&self, ids: Vec<ElementId>, hold: bool) -> Res<Request> {
        if ids.is_empty() {
            return Err("No elements to highlight.".into());
        }
        let generation = self.overlay.clear();
        self.request(Operation::Highlight(ids, generation, hold))
    }

    pub fn clear_highlight(&self) {
        self.overlay.clear();
    }

    pub fn set_highlights(
        &self,
        revision: u64,
        selected: BTreeSet<ElementId>,
        hover: Option<ElementId>,
    ) -> Res<()> {
        let session = self.session().ok_or("Choose a target first.")?.id();
        if self.overlay.select(revision, selected, hover) {
            self.send(Command::Selection(session))?;
        }
        Ok(())
    }

    pub fn validate_target(&self, target: &Target) -> Res<()> {
        if let Some(window) = target.window {
            platform::check_window(target, window)?;
        }
        if platform::process_info(target.pid, false).map(|(born, _)| born) != Some(target.born) {
            return Err("The target process exited or restarted.".into());
        }
        if !platform::enumerate()?.iter().any(|window| {
            window.pid == target.pid
                && window.visible
                && !window.title.is_empty()
                && target.window.is_none_or(|handle| handle == window.handle)
        }) {
            return Err("The target no longer has an inspectable window.".into());
        }
        Ok(())
    }

    pub fn watch(&self, id: ElementId, options: WatchOptions) -> Res<(Request, WatchStream)> {
        self.start_watch(id, options, false)
    }

    pub fn watch_highlighted(
        &self,
        id: ElementId,
        options: WatchOptions,
    ) -> Res<(Request, WatchStream)> {
        self.start_watch(id, options, true)
    }

    fn start_watch(
        &self,
        id: ElementId,
        options: WatchOptions,
        highlight: bool,
    ) -> Res<(Request, WatchStream)> {
        let options = WatchOptions::new(options.fields, Some(options.interval))?;
        let (pin, stream) = WatchPin::new(options, highlight);
        self.request(Operation::Watch(id, pin))
            .map(|request| (request, stream))
    }

    pub fn watches(&self) -> Res<Request> {
        self.request(Operation::Watches)
    }

    pub fn unwatch(&self, id: Option<ElementId>) -> Res<Request> {
        self.request(Operation::Unwatch(id))
    }

    fn request(&self, operation: Operation) -> Res<Request> {
        let session = self.session().ok_or("Choose a target first.")?.id();
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let (sender, reply) = mpsc::channel();
        self.send(Command::Live(session, operation, sender))?;
        Ok(Request { id, session, reply })
    }

    fn send(&self, command: Command) -> Res<()> {
        self.sender
            .send(command)
            .map_err(|_| "The UIA worker has stopped.".into())
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.overlay.clear();
        self.overlay.watch_session(0);
        if let Some(old) = self.session.take() {
            old.close(Connection::Detached, None);
        }
        let _ = self.send(Command::Shutdown);
    }
}

fn validate_config(config: Config) -> Res<()> {
    if config.reconcile_min.is_zero()
        || config.reconcile_max < config.reconcile_min
        || config.reconcile_max > Duration::from_secs(86_400)
    {
        return Err("Reconciliation requires 0 < minimum ≤ maximum ≤ 24 hours.".into());
    }
    Ok(())
}

struct Node {
    ui: UIElement,
    row: Element,
    runtime: Vec<i32>,
}

struct Root {
    handle: isize,
    complete: bool,
    subscription: Option<platform::Subscription>,
    registration_failed: bool,
    next_registration: Instant,
    interval: Duration,
    reconcile_at: Instant,
}
struct Cursor {
    parent: ElementId,
    previous: Option<UIElement>,
}

struct Scan {
    branch: ElementId,
    progressive: bool,
    queue: VecDeque<Cursor>,
    staged: BTreeMap<ElementId, Node>,
    started: Instant,
    priority: Priority,
}

enum Progress {
    Running,
    Finished {
        changed: bool,
        elapsed: Duration,
        priority: Priority,
    },
}

struct Attached {
    session: Session,
    config: Config,
    next_id: ElementId,
    windows: BTreeMap<ElementId, Root>,
    nodes: BTreeMap<ElementId, Node>,
    identities: HashMap<(ElementId, Vec<i32>), Vec<ElementId>>,
    event_ids: HashMap<(ElementId, Vec<i32>), HashSet<ElementId>>,
    jobs: Scheduler,
    scans: BTreeMap<ElementId, Scan>,
    failures: BTreeMap<ElementId, (u32, String)>,
    repeat: HashSet<ElementId>,
    next_poll: Instant,
    overlay: Overlay,
    highlighted: Option<(HashSet<ElementId>, u64)>,
    held: Option<HeldHighlight>,
    interactive: Option<InteractiveHighlights>,
    watches: BTreeMap<ElementId, WatchPin>,
    samples: HashMap<ElementId, (Instant, Res<TrackedSample>)>,
    seen: Seen,
    /// Why the target was lost, shown while waiting for it to reopen.
    lost: String,
}

/// Targets that already existed at the last healthy topology poll. They are
/// not candidates for reattachment: they are other instances, not the reopened target.
#[derive(Clone, Default)]
struct Seen {
    windows: HashSet<isize>,
    pids: HashSet<u32>,
    /// FILETIME of the poll. Processes created later are new even if their PID was reused.
    at: u64,
}

impl Seen {
    fn includes(&self, target: &Target) -> bool {
        match target.window {
            Some(handle) => self.windows.contains(&handle),
            None => self.pids.contains(&target.pid) && target.born < self.at,
        }
    }
}

fn filetime_now() -> u64 {
    const UNIX_EPOCH_AS_FILETIME: u64 = 116_444_736_000_000_000;
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    UNIX_EPOCH_AS_FILETIME + (since.as_nanos() / 100) as u64
}

#[derive(Clone)]
struct TrackedSample {
    ui: UIElement,
    element: Element,
    geometry: platform::Geometry,
}

const HOLD_INTERVAL: Duration = Duration::from_millis(100);
const WATCH_OUTLINE_INTERVAL: Duration = Duration::from_millis(33);
type Bounds = windows::Win32::Foundation::RECT;

struct HeldHighlight {
    ids: Vec<ElementId>,
    generation: u64,
    next: Instant,
    cursor: usize,
    bounds: BTreeMap<ElementId, Bounds>,
    submitted: Vec<(ElementId, Bounds)>,
}

struct InteractiveHighlights {
    selection: Selection,
    bounds: BTreeMap<ElementId, Bounds>,
    changes: BTreeMap<ElementId, (Bounds, Instant)>,
    selected: Vec<ElementId>,
    hover_next: Instant,
    selected_next: Instant,
    cursor: usize,
    submitted: Vec<Mark>,
}

fn run(receiver: mpsc::Receiver<Command>, overlay: &Overlay, ids: &AtomicU64) {
    // Drop Attached (COM elements) before Automation (the COM apartment).
    let automation = Automation::new();
    let mut active: Option<Attached> = None;
    let mut turns = 0u32;
    let mut scan_turns = 0u32;
    loop {
        let command = match receiver.try_recv() {
            Ok(command) => Some(command),
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => None,
        };
        if let Some(command) = command {
            if !handle(command, &automation, &mut active, overlay) {
                break;
            }
            if !turns.is_multiple_of(8) {
                turns = turns.wrapping_add(1);
                continue;
            }
        }
        turns = turns.wrapping_add(1);
        if let (Ok(automation), Some(attached)) = (&automation, &mut active) {
            match attached.session.status().connection {
                Connection::Detached | Connection::Unavailable => {
                    active = None;
                    continue;
                }
                Connection::Waiting => {
                    if let Some(next) = attached.reconnect(ids) {
                        active = Some(next);
                        continue;
                    }
                }
                _ => {}
            }
            scan_turns = scan_turns.wrapping_add(1);
            if attached.tick(automation, scan_turns.is_multiple_of(8)) {
                continue;
            }
        }
        if command_is_closed(&receiver, &automation, &mut active, overlay) {
            break;
        }
    }
}

fn command_is_closed(
    receiver: &mpsc::Receiver<Command>,
    automation: &Res<Automation>,
    active: &mut Option<Attached>,
    overlay: &Overlay,
) -> bool {
    let timeout = Duration::from_millis(60);
    let timeout = active
        .as_ref()
        .and_then(Attached::next_watch_outline)
        .map_or(timeout, |(_, next)| {
            timeout.min(next.saturating_duration_since(Instant::now()))
        });
    match receiver.recv_timeout(timeout) {
        Ok(command) => !handle(command, automation, active, overlay),
        Err(mpsc::RecvTimeoutError::Disconnected) => true,
        Err(mpsc::RecvTimeoutError::Timeout) => false,
    }
}

fn handle(
    command: Command,
    automation: &Res<Automation>,
    active: &mut Option<Attached>,
    overlay: &Overlay,
) -> bool {
    match command {
        Command::Attach(session) => {
            if automation.is_ok() {
                *active = Some(Attached::new(session, overlay.clone()));
            } else if let Err(error) = automation {
                session.close(Connection::Unavailable, Some(error.clone()));
            }
        }
        Command::Detach => *active = None,
        Command::Configure(config) => {
            if let Some(attached) = active {
                attached.configure(config);
            }
        }
        Command::Selection(session) => {
            if let (Ok(automation), Some(attached)) = (automation, active.as_mut())
                && attached.session.id() == session
                && attached.session.status().connection.is_live()
                && let Some(selection) = overlay.take_selection()
            {
                attached.update_selection(automation, selection);
            }
        }
        Command::Pick(session, point, refresh, sender) => {
            let result = match (automation, active.as_mut()) {
                (Ok(automation), Some(attached))
                    if attached.session.id() == session
                        && attached.session.status().connection.is_live() =>
                {
                    attached.pick_element(automation, point, refresh)
                }
                _ => Ok(None),
            };
            let _ = sender.send(result);
        }
        Command::Live(id, operation, sender) => {
            let result = match (automation, active.as_mut().filter(|a| a.session.id() == id)) {
                (Ok(automation), Some(attached))
                    if attached.session.status().connection.is_live() =>
                {
                    let start = Instant::now();
                    let result = attached.live(automation, operation);
                    attached
                        .session
                        .0
                        .diagnostics
                        .lock()
                        .unwrap()
                        .live
                        .record(start.elapsed());
                    if let Err(error) = &result {
                        attached.session.error(error.clone());
                    }
                    if attached.session.status().connection == Connection::Detached {
                        Err("The target session was superseded.".into())
                    } else {
                        result
                    }
                }
                (_, Some(attached))
                    if attached.session.status().connection == Connection::Waiting =>
                {
                    Err("The target closed. Waiting for it to reopen.".into())
                }
                _ => Err("The target session is unavailable.".into()),
            };
            let _ = sender.send(result);
        }
        Command::Shutdown => return false,
    }
    true
}

impl Attached {
    fn new(session: Session, overlay: Overlay) -> Self {
        let config = session.0.config;
        Self {
            session,
            config,
            next_id: 1,
            windows: BTreeMap::new(),
            nodes: BTreeMap::new(),
            identities: HashMap::new(),
            event_ids: HashMap::new(),
            jobs: Scheduler::default(),
            scans: BTreeMap::new(),
            failures: BTreeMap::new(),
            repeat: HashSet::new(),
            next_poll: Instant::now(),
            overlay,
            highlighted: None,
            held: None,
            interactive: None,
            watches: BTreeMap::new(),
            samples: HashMap::new(),
            seen: Seen::default(),
            lost: String::new(),
        }
    }

    /// Releases the live state of a target that closed and starts waiting
    /// for it to reopen, or marks the session unavailable.
    fn lose(&mut self, reason: &str) {
        if !self.config.reconnect {
            self.session
                .close(Connection::Unavailable, Some(reason.into()));
            return;
        }
        let message = format!(
            "{reason} Waiting for {} to reopen.",
            self.session.target().spec().describe()
        );
        self.session
            .close(Connection::Waiting, Some(message.clone()));
        // Keep the stale index for browsing, but drop the dead UIA elements,
        // watches, and outlines. Dropping the old state clears its outlines.
        let mut fresh = Attached::new(self.session.clone(), self.overlay.clone());
        fresh.config = self.config;
        fresh.seen = std::mem::take(&mut self.seen);
        fresh.lost = message;
        drop(std::mem::replace(self, fresh));
    }

    /// While waiting, looks for the reopened target. Returns the attachment
    /// for the new session when exactly one new target matches.
    fn reconnect(&mut self, ids: &AtomicU64) -> Option<Attached> {
        let now = Instant::now();
        if now < self.next_poll {
            return None;
        }
        self.next_poll = now + WINDOW_POLL;
        let targets = match platform::targets() {
            Ok(targets) => targets,
            Err(error) => {
                self.session.error(error);
                return None;
            }
        };
        let fresh = targets
            .into_iter()
            .filter(|target| !self.seen.includes(target))
            .collect();
        let spec = self.session.target().spec();
        let message = match spec.resolve(fresh, Target::spec) {
            Match::Found(target) => {
                let session =
                    Session::new(ids.fetch_add(1, Ordering::Relaxed), target, self.config);
                *self.session.0.successor.lock().unwrap() = Some(session.clone());
                return Some(Attached::new(session, self.overlay.clone()));
            }
            Match::Missing => self.lost.clone(),
            Match::Ambiguous(_) => format!(
                "Several new targets match {}. Choose one from the target list.",
                spec.describe()
            ),
        };
        let mut status = self.session.0.status.lock().unwrap();
        if status.connection == Connection::Waiting && status.error.as_ref() != Some(&message) {
            status.error = Some(message);
        }
        None
    }

    fn configure(&mut self, config: Config) {
        let previous = self.config;
        self.config = config;
        if !config.reconnect {
            let mut status = self.session.0.status.lock().unwrap();
            if status.connection == Connection::Waiting {
                status.connection = Connection::Unavailable;
            }
        }
        let now = Instant::now();
        for root in self.windows.values_mut() {
            if previous.events != config.events {
                root.subscription = None;
                root.registration_failed = false;
                root.next_registration = now;
            }
            if previous.reconcile_min != config.reconcile_min
                || previous.reconcile_max != config.reconcile_max
            {
                root.interval = config.reconcile_min;
                root.reconcile_at = now + root.interval;
            }
        }
        self.update_status();
    }

    fn allocate(&mut self) -> ElementId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn update_status(&self) {
        let mut status = self.session.0.status.lock().unwrap();
        status.paused = !self.config.background;
        if !status.connection.is_live() {
            return;
        }
        status.partial =
            self.windows.is_empty() || self.windows.values().any(|root| !root.complete);
        status.pending = self.jobs.len();
        status.event_warning = self.windows.values().any(|root| root.registration_failed);
        status.error = self
            .failures
            .values()
            .next()
            .map(|(_, error)| error.clone());
        status.connection = if status.partial {
            Connection::Indexing
        } else if status.pending != 0 || status.error.is_some() {
            Connection::Refreshing
        } else {
            Connection::Current
        };
        if !status.partial {
            self.session
                .0
                .diagnostics
                .lock()
                .unwrap()
                .initial_coverage
                .get_or_insert_with(|| self.session.0.attached_at.elapsed());
        }
    }

    fn topology(&mut self, now: Instant) -> Res<()> {
        self.next_poll = now + WINDOW_POLL;
        let target = self.session.target();
        let pid = target.pid;
        let selected = target.window;
        if platform::process_info(pid, false).map(|(born, _)| born) != Some(target.born) {
            self.lose("The target process exited or restarted.");
            return Ok(());
        }
        let at = filetime_now();
        let windows = platform::enumerate()?;
        let seen = Seen {
            windows: windows
                .iter()
                .filter(|w| w.visible && !w.title.is_empty())
                .map(|w| w.handle)
                .collect(),
            pids: windows
                .iter()
                .filter(|w| w.visible && !w.title.is_empty())
                .map(|w| w.pid)
                .collect(),
            at,
        };
        let found: Vec<_> = windows
            .into_iter()
            .filter(|w| w.pid == pid && selected.is_none_or(|handle| handle == w.handle))
            .collect();
        if selected.is_some() && found.is_empty() {
            self.lose("The selected window closed.");
            return Ok(());
        }
        self.seen = seen;
        let removed: Vec<_> = self
            .windows
            .iter()
            .filter(|(_, root)| !found.iter().any(|w| w.handle == root.handle))
            .map(|(&id, _)| id)
            .collect();
        for id in removed {
            self.windows.remove(&id);
            self.forget_branch(id);
        }
        for window in found {
            if self
                .windows
                .values()
                .any(|root| root.handle == window.handle)
            {
                continue;
            }
            let id = self.allocate();
            self.windows.insert(
                id,
                Root {
                    handle: window.handle,
                    complete: false,
                    subscription: None,
                    registration_failed: false,
                    next_registration: now,
                    interval: self.config.reconcile_min,
                    reconcile_at: now + self.config.reconcile_min,
                },
            );
            self.jobs.schedule(id, Priority::Discovery, now);
        }
        Ok(())
    }

    fn forget_branch(&mut self, branch: ElementId) {
        for id in self
            .session
            .0
            .index
            .replace_branch(branch, Vec::new(), false)
            .into_iter()
            .chain([branch])
        {
            self.remove_node(id);
        }
    }

    fn remove_node(&mut self, id: ElementId) {
        self.samples.remove(&id);
        if self
            .watches
            .get(&id)
            .is_some_and(|pin| pin.outline_next.is_some())
        {
            self.overlay.watch_mark(self.session.id(), id, None, false);
        }
        if self
            .highlighted
            .as_ref()
            .is_some_and(|(elements, _)| elements.contains(&id))
        {
            self.clear_highlight();
        }
        self.jobs.remove(id);
        self.scans.remove(&id);
        self.failures.remove(&id);
        self.repeat.remove(&id);
        if let Some(old) = self.nodes.remove(&id) {
            let key = (old.row.window, old.runtime.clone());
            if let Some(ids) = self.event_ids.get_mut(&key) {
                ids.remove(&id);
                if ids.is_empty() {
                    self.event_ids.remove(&key);
                }
            }
            if let Some(parent) = old.row.parent {
                let key = (parent, old.runtime);
                if let Some(ids) = self.identities.get_mut(&key) {
                    ids.retain(|value| *value != id);
                    if ids.is_empty() {
                        self.identities.remove(&key);
                    }
                }
            }
        }
    }

    fn remember(&mut self, node: Node) {
        if !node.runtime.is_empty() {
            self.event_ids
                .entry((node.row.window, node.runtime.clone()))
                .or_default()
                .insert(node.row.id);
        }
        if let Some(parent) = node.row.parent {
            let ids = self
                .identities
                .entry((parent, node.runtime.clone()))
                .or_default();
            if !ids.contains(&node.row.id) {
                ids.push(node.row.id);
            }
        }
        self.nodes.insert(node.row.id, node);
    }

    fn tick(&mut self, automation: &Automation, oldest: bool) -> bool {
        if !self.session.status().connection.is_live() {
            return false;
        }
        let now = Instant::now();
        if now >= self.next_poll {
            match self.topology(now) {
                Ok(()) => {
                    self.failures.remove(&0);
                }
                Err(error) => {
                    self.session.error(error.clone());
                    self.failures.insert(0, (1, error));
                }
            }
            self.update_status();
            return true;
        }
        self.samples.retain(|_, (sampled, _)| {
            now.saturating_duration_since(*sampled) < Duration::from_millis(35)
        });
        let picked_tracking = self.track_highlight(automation, now);
        let picked_interactive = self.track_interactive(automation, now);
        let picked_watch_outline = self.track_watch_outline(automation, now);
        let picked_watch = self.track_watch(automation, now);
        self.events(automation, now);
        let Some((branch, priority)) = self.jobs.pop_allowed(now, oldest, !self.config.background)
        else {
            self.update_status();
            return picked_tracking || picked_interactive || picked_watch_outline || picked_watch;
        };
        let overlapping: Vec<_> = self
            .scans
            .keys()
            .copied()
            .filter(|&other| {
                other != branch && (self.contains(other, branch) || self.contains(branch, other))
            })
            .collect();
        if !overlapping.is_empty() && self.config.background {
            self.jobs
                .schedule(branch, priority, now + Duration::from_millis(15));
            return true;
        }
        for other in overlapping {
            self.scans.remove(&other);
        }
        let start = Instant::now();
        let result = self.step(automation, branch, priority);
        self.session
            .0
            .diagnostics
            .lock()
            .unwrap()
            .scan_step
            .record(start.elapsed());
        match result {
            Ok(Progress::Finished {
                changed,
                elapsed,
                priority,
            }) => {
                self.failures.remove(&branch);
                let mut diagnostics = self.session.0.diagnostics.lock().unwrap();
                diagnostics.last_update = Some(SystemTime::now());
                match priority {
                    Priority::Discovery => &mut diagnostics.discovery,
                    Priority::Explicit | Priority::Dirty => &mut diagnostics.refresh,
                    Priority::Reconcile => {
                        diagnostics.last_reconciled = diagnostics.last_update;
                        &mut diagnostics.reconciliation
                    }
                }
                .record(elapsed);
                drop(diagnostics);
                if let Some(root) = self.windows.get_mut(&branch) {
                    let config = self.config;
                    root.interval = if changed {
                        config.reconcile_min
                    } else if priority == Priority::Reconcile {
                        (root.interval * 2).min(config.reconcile_max)
                    } else {
                        root.interval
                    };
                    root.reconcile_at = Instant::now() + root.interval;
                }
                if self.repeat.remove(&branch) {
                    self.invalidate_after(branch, Instant::now() + EVENT_DELAY);
                }
            }
            Ok(Progress::Running) => self.jobs.schedule(branch, priority, Instant::now()),
            Err(error) => {
                self.scans.remove(&branch);
                self.repeat.remove(&branch);
                self.session.0.index.mark_stale(branch);
                let attempts = self
                    .failures
                    .get(&branch)
                    .map_or(1, |(count, _)| count.saturating_add(1));
                let error = format!("Branch {branch}: {error}");
                self.session.error(error.clone());
                self.failures.insert(branch, (attempts, error));
                if let Some(parent) = self.nodes.get(&branch).and_then(|node| node.row.parent) {
                    self.invalidate_after(parent, Instant::now() + EVENT_DELAY);
                }
                let delay = Duration::from_millis(250 * (1 << attempts.min(6)));
                self.jobs.schedule(branch, priority, Instant::now() + delay);
            }
        }
        self.update_status();
        true
    }

    fn events(&mut self, automation: &Automation, now: Instant) {
        let mut work = HashSet::new();
        let mut hints = 0;
        let mut attempted_registration = false;
        for (&window, root) in &mut self.windows {
            if self.config.events
                && !attempted_registration
                && now >= root.next_registration
                && (root.subscription.is_none() || root.registration_failed)
                && let Some(node) = self.nodes.get(&window)
            {
                attempted_registration = true;
                let subscription = root.subscription.get_or_insert_with(|| {
                    platform::Subscription::new(automation, node.ui.clone())
                });
                let errors = subscription.register(automation);
                if root.registration_failed && errors.is_empty() {
                    work.insert(window);
                }
                root.registration_failed = !errors.is_empty();
                root.next_registration = now + self.config.reconcile_min;
                for error in errors {
                    self.session.error(format!("Window {window}: {error}"));
                }
            }
            if let Some(subscription) = &root.subscription {
                let (overflow, events) = subscription.drain();
                if overflow {
                    work.insert(window);
                }
                for event in events {
                    hints += 1;
                    let branch = self
                        .event_ids
                        .get(&(window, event.runtime))
                        .filter(|ids| ids.len() == 1)
                        .and_then(|ids| ids.iter().next())
                        .and_then(|id| {
                            if event.parent {
                                self.nodes[id].row.parent
                            } else {
                                Some(*id)
                            }
                        })
                        .unwrap_or(window);
                    work.insert(branch);
                }
            }
            if self.config.background && root.complete && now >= root.reconcile_at {
                self.jobs.schedule(window, Priority::Reconcile, now);
                root.reconcile_at = now + root.interval;
            }
        }
        if hints > 0 {
            self.session.0.diagnostics.lock().unwrap().events += hints;
        }
        for branch in work {
            self.invalidate_after(branch, now + EVENT_DELAY);
        }
    }

    fn contains(&self, branch: ElementId, mut node: ElementId) -> bool {
        loop {
            if branch == node {
                return true;
            }
            let Some(parent) = self.nodes.get(&node).and_then(|node| node.row.parent) else {
                return false;
            };
            node = parent;
        }
    }

    fn begin(&self, automation: &Automation, branch: ElementId, priority: Priority) -> Res<Scan> {
        let started = Instant::now();
        let index = &self.session.0.index;
        let (node, progressive) = if let Some(root) = self.windows.get(&branch) {
            platform::check_window(self.session.target(), root.handle)?;
            let ui = automation.root(root.handle)?;
            let mut row = index
                .element(branch)
                .map(|row| (*row).clone())
                .unwrap_or_else(|| blank(branch, None, branch));
            platform::read_core(&ui, &mut row, root.handle)?;
            (
                Node {
                    runtime: platform::cached_runtime(&ui),
                    ui,
                    row,
                },
                !root.complete && index.element(branch).is_none(),
            )
        } else {
            let previous = self
                .nodes
                .get(&branch)
                .ok_or("The branch no longer exists.")?;
            let ui = previous
                .ui
                .build_updated_cache(&automation.cache)
                .map_err(platform::ui_error)?;
            let mut row = previous.row.clone();
            let root = self.windows.get(&row.window).ok_or("The window closed.")?;
            platform::read_core(&ui, &mut row, root.handle)?;
            (
                Node {
                    runtime: previous.runtime.clone(),
                    ui,
                    row,
                },
                false,
            )
        };
        Ok(Scan {
            branch,
            progressive,
            queue: VecDeque::from([Cursor {
                parent: branch,
                previous: None,
            }]),
            staged: BTreeMap::from([(branch, node)]),
            started,
            priority,
        })
    }

    fn step(
        &mut self,
        automation: &Automation,
        branch: ElementId,
        priority: Priority,
    ) -> Res<Progress> {
        let started = self.scans.remove(&branch);
        let mut processed = u64::from(started.is_none());
        let mut scan = match started {
            Some(scan) => scan,
            None => self.begin(automation, branch, priority)?,
        };
        let mut published = Vec::new();
        if scan.progressive && !self.nodes.contains_key(&branch) {
            let node = &scan.staged[&branch];
            published.push(Node {
                ui: node.ui.clone(),
                row: node.row.clone(),
                runtime: node.runtime.clone(),
            });
        }
        let budget = Instant::now() + Duration::from_millis(8);
        for _ in 0..16 {
            let Some(cursor) = scan.queue.front_mut() else {
                break;
            };
            let parent = &scan.staged[&cursor.parent];
            let anchor = cursor.previous.as_ref().unwrap_or(&parent.ui);
            let Some(ui) =
                automation.next(anchor, cursor.previous.is_some(), self.config.tree_view)?
            else {
                scan.queue.pop_front();
                if Instant::now() >= budget {
                    break;
                }
                continue;
            };
            cursor.previous = Some(ui.clone());
            let parent_id = parent.row.id;
            let window = parent.row.window;
            let runtime = platform::cached_runtime(&ui);
            let mut row = blank(0, Some(parent_id), window);
            platform::read_core(&ui, &mut row, self.windows[&window].handle)?;
            processed += 1;
            let old = if scan.progressive {
                None
            } else {
                self.identities
                    .get(&(parent_id, runtime.clone()))
                    .and_then(|ids| {
                        ids.iter()
                            .filter_map(|id| self.nodes.get(id))
                            .find(|candidate| {
                                !scan.staged.contains_key(&candidate.row.id)
                                    && candidate.row.control_type == row.control_type
                                    && automation
                                        .client
                                        .compare_elements(&candidate.ui, &ui)
                                        .unwrap_or(false)
                            })
                    })
            };
            if let Some(old) = old {
                row.id = old.row.id;
                row.discovered_at = old.row.discovered_at;
                row.validated_at = old.row.validated_at;
            } else {
                row.id = self.allocate();
            }
            scan.queue.push_back(Cursor {
                parent: row.id,
                previous: None,
            });
            if scan.progressive {
                published.push(Node {
                    ui: ui.clone(),
                    row: row.clone(),
                    runtime: runtime.clone(),
                });
            }
            scan.staged.insert(row.id, Node { ui, row, runtime });
            if Instant::now() >= budget {
                break;
            }
        }
        self.session
            .0
            .index
            .publish(published.iter().map(|node| node.row.clone()));
        for node in published {
            self.remember(node);
        }
        {
            let mut diagnostics = self.session.0.diagnostics.lock().unwrap();
            diagnostics.elements_processed += processed;
            if !self.session.0.index.is_empty() {
                diagnostics
                    .first_result
                    .get_or_insert_with(|| self.session.0.attached_at.elapsed());
            }
        }
        if !scan.queue.is_empty() {
            self.scans.insert(branch, scan);
            return Ok(Progress::Running);
        }
        let priority = scan.priority;
        let elapsed = scan.started.elapsed();
        let changed = self.finish(scan);
        if let Some(root) = self.windows.get_mut(&branch) {
            root.complete = true;
        }
        Ok(Progress::Finished {
            changed,
            elapsed,
            priority,
        })
    }

    fn finish(&mut self, scan: Scan) -> bool {
        let mut changed = scan.progressive
            || scan.staged.values().any(|node| {
                self.nodes.get(&node.row.id).is_none_or(|old| {
                    old.row.name != node.row.name
                        || old.row.automation_id != node.row.automation_id
                        || old.row.control_type != node.row.control_type
                        || old.row.visibility != node.row.visibility
                })
            });
        let rows = scan.staged.values().map(|node| node.row.clone()).collect();
        for id in self.session.0.index.replace_branch(
            scan.branch,
            rows,
            self.repeat.contains(&scan.branch),
        ) {
            changed = true;
            self.remove_node(id);
        }
        for (_, node) in scan.staged {
            self.remember(node);
        }
        changed
    }

    fn live(&mut self, automation: &Automation, operation: Operation) -> Res<LiveReply> {
        match operation {
            Operation::Inspect(id, details) => {
                self.clear_highlight();
                self.inspect(automation, id, details)
                    .map(LiveReply::Inspection)
            }
            Operation::Highlight(ids, generation, hold) => self
                .highlight(automation, ids, generation, hold)
                .map(LiveReply::Highlighted),
            Operation::Watch(id, mut pin) => {
                if !self.nodes.contains_key(&id) && !self.watches.contains_key(&id) {
                    return Err("Unknown element ID.".into());
                }
                pin.observe(id, self.watch_sample(automation, id, &pin.options).ok());
                self.overlay.watch_mark(self.session.id(), id, None, false);
                if pin.outline_next.is_some() {
                    self.update_watch_mark(id, false);
                    pin.outline_next = Some(Instant::now() + WATCH_OUTLINE_INTERVAL);
                }
                let info = pin.info(id);
                self.watches.insert(id, pin);
                Ok(LiveReply::Watching(info))
            }
            Operation::Watches => Ok(LiveReply::Watches(
                self.watches.iter().map(|(&id, pin)| pin.info(id)).collect(),
            )),
            Operation::Unwatch(id) => {
                let count = if let Some(id) = id {
                    usize::from(self.watches.remove(&id).is_some())
                } else {
                    let count = self.watches.len();
                    self.watches.clear();
                    count
                };
                self.prune_watch_marks();
                Ok(LiveReply::Unwatched(count))
            }
            Operation::Refresh(branch) => {
                let now = Instant::now();
                if branch.is_none() && self.windows.is_empty() {
                    self.topology(now)?;
                    if !self.session.status().connection.is_live() {
                        return Err("The target session is unavailable.".into());
                    }
                }
                let branches = match branch {
                    Some(id) if self.nodes.contains_key(&id) => vec![id],
                    Some(_) => return Err("Unknown element ID.".into()),
                    None => self.windows.keys().copied().collect(),
                };
                for id in branches {
                    self.invalidate(id);
                    self.jobs.schedule(id, Priority::Explicit, now);
                }
                self.update_status();
                Ok(LiveReply::RefreshQueued)
            }
        }
    }

    fn pick_element(
        &mut self,
        automation: &Automation,
        point: PickerPoint,
        refresh: bool,
    ) -> Res<Option<PickerHit>> {
        let now = Instant::now();
        let root_for_point = |roots: &BTreeMap<ElementId, Root>| {
            roots
                .iter()
                .find_map(|(&id, root)| (root.handle == point.window).then_some(id))
        };
        if refresh {
            platform::check_window(self.session.target(), point.window)?;
            if root_for_point(&self.windows).is_none() {
                self.topology(now)?;
            }
        }
        let Some(window) = root_for_point(&self.windows) else {
            return Ok(None);
        };
        let walker = automation.walker(self.config.tree_view);
        let raw = automation
            .client
            .element_from_point_build_cache(point.point.into(), &automation.tracking_cache)
            .map_err(platform::ui_error)?;
        let mut element = match self.config.tree_view {
            TreeView::Raw => raw,
            TreeView::Control => walker
                .normalize_build_cache(&raw, &automation.tracking_cache)
                .map_err(platform::ui_error)?,
        };
        let bounds = outline_bounds(&platform::cached_geometry(&element, point.window)).ok();
        let runtime_id = platform::cached_runtime(&element);
        let unindexed_root = (!self.nodes.contains_key(&window))
            .then(|| automation.root(point.window).ok())
            .flatten();
        for depth in 0..128 {
            let runtime = if depth == 0 {
                runtime_id.clone()
            } else {
                platform::cached_runtime(&element)
            };
            let id = self.event_ids.get(&(window, runtime)).and_then(|ids| {
                ids.iter().copied().find(|id| {
                    automation
                        .client
                        .compare_elements(&self.nodes[id].ui, &element)
                        .unwrap_or(false)
                })
            });
            if let Some(id) = id {
                if depth == 0 {
                    return Ok(Some(PickerHit {
                        id: Some(id),
                        bounds,
                        runtime_id,
                    }));
                }
                if refresh {
                    self.schedule_pick_refresh(id, now);
                }
                return Ok(Some(PickerHit {
                    id: None,
                    bounds,
                    runtime_id,
                }));
            }
            if let Some(root) = &unindexed_root
                && automation
                    .client
                    .compare_elements(root, &element)
                    .unwrap_or(false)
            {
                if refresh {
                    self.schedule_pick_refresh(window, now);
                }
                return Ok(Some(PickerHit {
                    id: None,
                    bounds,
                    runtime_id,
                }));
            }
            let Ok(parent) = walker.get_parent_build_cache(&element, &automation.cache) else {
                break;
            };
            element = parent;
        }
        Ok(None)
    }

    fn schedule_pick_refresh(&mut self, id: ElementId, now: Instant) {
        // Resume a covering scan even when background discovery is paused.
        let branch = self
            .scans
            .keys()
            .copied()
            .find(|&branch| self.contains(branch, id))
            .unwrap_or(id);
        self.jobs.schedule(branch, Priority::Explicit, now);
        self.update_status();
    }

    fn highlight(
        &mut self,
        automation: &Automation,
        mut ids: Vec<ElementId>,
        generation: u64,
        hold: bool,
    ) -> Res<Highlights> {
        self.held = None;
        let mut seen = HashSet::new();
        ids.retain(|id| seen.insert(*id));
        let mut bounds = Vec::new();
        let mut skipped = Vec::new();
        for &id in &ids {
            if !self.overlay.is_current(generation) {
                return Err("The highlight request was superseded.".into());
            }
            let result = self.highlight_bounds(automation, id, true);
            match result {
                Ok(rect) => bounds.push((id, rect)),
                Err(error) => skipped.push((id, error)),
            }
        }
        let mut shown = Vec::new();
        if !bounds.is_empty() {
            let drawn = self.overlay.show(
                bounds.clone(),
                generation,
                (!hold).then_some(overlay::VISIBLE_FOR),
            )?;
            for &(id, _) in &bounds {
                if drawn.contains(&id) {
                    shown.push(id);
                } else {
                    skipped.push((
                        id,
                        "The element's border is outside the visible monitors.".into(),
                    ));
                }
            }
            if !hold {
                self.highlighted = (!drawn.is_empty()).then_some((drawn, generation));
            }
        }
        if hold {
            bounds.sort_unstable_by_key(|(id, _)| *id);
            self.held = Some(HeldHighlight {
                ids,
                generation,
                next: Instant::now() + HOLD_INTERVAL,
                cursor: 0,
                bounds: bounds.iter().copied().collect(),
                submitted: bounds,
            });
        } else if ids.len() == 1 && shown.is_empty() {
            return Err(skipped.pop().unwrap().1);
        }
        Ok(Highlights {
            visible_for: overlay::VISIBLE_FOR,
            held: hold,
            shown,
            skipped,
        })
    }

    fn highlight_bounds(
        &mut self,
        automation: &Automation,
        id: ElementId,
        foreground: bool,
    ) -> Res<Bounds> {
        let rect = if foreground {
            let (ui, row) = self.revalidate(automation, id)?;
            platform::live_bounds(&ui, self.windows[&row.window].handle)?
        } else {
            let sample = self.tracked_sample(automation, id)?;
            return outline_bounds(&sample.geometry);
        };
        if rect.left >= rect.right || rect.top >= rect.bottom {
            return Err("The element has unusable bounds.".into());
        }
        Ok(rect)
    }

    fn tracking_outline(&self, automation: &Automation, id: ElementId) -> Res<Bounds> {
        if let Some((time, Ok(sample))) = self.samples.get(&id)
            && time.elapsed() < Duration::from_millis(35)
        {
            return outline_bounds(&sample.geometry);
        }
        let node = self.nodes.get(&id).ok_or("The element is unavailable.")?;
        let root = self
            .windows
            .get(&node.row.window)
            .ok_or("The window closed.")?;
        platform::check_window(self.session.target(), root.handle)?;
        let element = node
            .ui
            .build_updated_cache(&automation.tracking_cache)
            .map_err(platform::ui_error)?;
        if !node.runtime.is_empty() {
            let cached = platform::cached_runtime(&element);
            let runtime = if cached.is_empty() {
                element.get_runtime_id().map_err(platform::ui_error)?
            } else {
                cached
            };
            if runtime != node.runtime {
                return Err("The element identity changed.".into());
            }
        }
        outline_bounds(&platform::cached_geometry(&element, root.handle))
    }

    fn tracked_sample(&mut self, automation: &Automation, id: ElementId) -> Res<TrackedSample> {
        if let Some((sampled, result)) = self.samples.get(&id)
            && sampled.elapsed() < Duration::from_millis(35)
        {
            return result.clone();
        }
        let result = self.validate(automation, id, false).map(|(ui, element)| {
            let geometry = platform::cached_geometry(&ui, self.windows[&element.window].handle);
            TrackedSample {
                ui,
                element,
                geometry,
            }
        });
        self.samples.insert(id, (Instant::now(), result.clone()));
        result
    }

    fn watch_sample(
        &mut self,
        automation: &Automation,
        id: ElementId,
        options: &WatchOptions,
    ) -> Res<Properties> {
        let sample = self.tracked_sample(automation, id)?;
        let full = options.fields.is_empty();
        let wants = |name: &str| {
            full || options
                .fields
                .iter()
                .any(|field| field.eq_ignore_ascii_case(name))
        };
        let bounds = sample.geometry.bounds.map(|bounds| {
            format!(
                "x={}, y={}, width={}, height={}",
                bounds.left,
                bounds.top,
                i64::from(bounds.right) - i64::from(bounds.left),
                i64::from(bounds.bottom) - i64::from(bounds.top)
            )
        });
        let core = [
            ("Name", sample.element.name),
            ("AutomationId", sample.element.automation_id),
            ("ControlType", sample.element.control_type),
            ("Bounds", bounds),
            (
                "Selected",
                sample.geometry.selected.map(|value| value.to_string()),
            ),
            (
                "Visible",
                sample.geometry.visible.map(|value| value.to_string()),
            ),
        ];
        let extra_fields: Vec<_> = options
            .fields
            .iter()
            .map(String::as_str)
            .filter(|field| {
                !core
                    .iter()
                    .any(|(name, _)| field.eq_ignore_ascii_case(name))
            })
            .collect();
        let details = if full {
            Some(automation.more_details(&sample.ui)?)
        } else if !extra_fields.is_empty() {
            Some(automation.selected_details(&sample.ui, &extra_fields)?)
        } else {
            None
        };
        let mut properties = Properties::new();
        if let Some(details) = details {
            for (name, value) in details.properties {
                if !["BoundingRectangle", "SelectionItemPattern.IsSelected"]
                    .iter()
                    .any(|field| name.eq_ignore_ascii_case(field))
                {
                    properties.insert(name, value);
                }
            }
            if full && !details.patterns.is_empty() {
                properties.insert("Supported patterns".into(), details.patterns.join(", "));
            }
        }
        properties.extend(
            core.into_iter()
                .filter(|(name, _)| wants(name))
                .filter_map(|(name, value)| value.map(|value| (name.into(), value))),
        );
        Ok(properties)
    }

    fn track_watch(&mut self, automation: &Automation, now: Instant) -> bool {
        let previous_count = self.watches.len();
        self.watches.retain(|_, pin| pin.is_active());
        if self.watches.len() != previous_count {
            self.prune_watch_marks();
        }
        let Some((&id, _)) = self
            .watches
            .iter()
            .filter(|(_, pin)| pin.next <= now)
            .min_by_key(|(_, pin)| pin.next)
        else {
            return false;
        };
        let mut pin = self.watches.remove(&id).unwrap();
        let sample = self.watch_sample(automation, id, &pin.options).ok();
        let (active, changed) = pin.observe(id, sample);
        if active {
            if pin.outline_next.is_some() {
                self.update_watch_mark(id, changed);
            }
            self.watches.insert(id, pin);
        } else if pin.outline_next.is_some() {
            self.overlay.watch_mark(self.session.id(), id, None, false);
        }
        if changed
            && self.interactive.is_some()
            && let Ok(bounds) = self.highlight_bounds(automation, id, false)
            && let Some(mut tracking) = self.interactive.take()
        {
            if tracking.selection.selected.contains(&id) || tracking.selection.hover == Some(id) {
                tracking.bounds.insert(id, bounds);
            }
            tracking.changes.insert(id, (bounds, Instant::now()));
            self.submit_selection(&mut tracking);
            self.interactive = Some(tracking);
        }
        true
    }

    fn update_watch_mark(&self, id: ElementId, changed: bool) {
        let bounds = self
            .samples
            .get(&id)
            .and_then(|(_, sample)| outline_bounds(&sample.as_ref().ok()?.geometry).ok());
        self.overlay
            .watch_mark(self.session.id(), id, bounds, changed);
    }

    fn next_watch_outline(&self) -> Option<(ElementId, Instant)> {
        self.watches
            .iter()
            .filter_map(|(&id, pin)| pin.outline_next.map(|next| (id, next)))
            .min_by_key(|&(_, next)| next)
    }

    fn track_watch_outline(&mut self, automation: &Automation, now: Instant) -> bool {
        let Some((id, next)) = self.next_watch_outline().filter(|&(_, next)| next <= now) else {
            return false;
        };
        let bounds = self.tracking_outline(automation, id).ok();
        self.overlay
            .watch_mark(self.session.id(), id, bounds, false);
        self.watches.get_mut(&id).unwrap().outline_next =
            Some((next + WATCH_OUTLINE_INTERVAL).max(Instant::now()));
        true
    }

    fn prune_watch_marks(&self) {
        self.overlay.retain_watch_marks(self.session.id(), |id| {
            self.watches
                .get(&id)
                .is_some_and(|pin| pin.outline_next.is_some())
        });
    }

    fn update_selection(&mut self, automation: &Automation, selection: Selection) {
        let now = Instant::now();
        let mut tracking = self
            .interactive
            .take()
            .filter(|old| old.selection.generation == selection.generation)
            .unwrap_or_else(|| InteractiveHighlights {
                selection: Selection::default(),
                bounds: BTreeMap::new(),
                changes: BTreeMap::new(),
                selected: Vec::new(),
                hover_next: now,
                selected_next: now,
                cursor: 0,
                submitted: Vec::new(),
            });
        let previous = tracking.selection.clone();
        tracking.selection = selection;
        if previous.selected != tracking.selection.selected {
            let added = tracking
                .selection
                .selected
                .difference(&previous.selected)
                .next()
                .copied();
            tracking.selected = tracking.selection.selected.iter().copied().collect();
            tracking.cursor = 0;
            tracking.selected_next = now;
            self.session
                .0
                .highlight_status
                .lock()
                .unwrap()
                .retain(|id, _| tracking.selection.selected.contains(id));
            if let Some(id) = added {
                self.sample_outline(automation, &mut tracking, id);
            }
        }
        tracking.bounds.retain(|id, _| {
            tracking.selection.selected.contains(id) || tracking.selection.hover == Some(*id)
        });
        if previous.hover != tracking.selection.hover
            && let Some(id) = tracking.selection.hover
        {
            // Resolve only the most recent hover before discovery resumes.
            self.sample_outline(automation, &mut tracking, id);
            tracking.hover_next = Instant::now() + HOLD_INTERVAL;
        }
        self.submit_selection(&mut tracking);
        self.interactive = Some(tracking);
    }

    fn sample_outline(
        &mut self,
        automation: &Automation,
        tracking: &mut InteractiveHighlights,
        id: ElementId,
    ) {
        let result = self.tracking_outline(automation, id);
        match &result {
            Ok(bounds) => {
                tracking.bounds.insert(id, *bounds);
            }
            Err(_) => {
                tracking.bounds.remove(&id);
                tracking.changes.remove(&id);
            }
        }
        if tracking.selection.selected.contains(&id) {
            let mut status = self.session.0.highlight_status.lock().unwrap();
            if let Err(error) = result {
                status.insert(id, error);
            } else {
                status.remove(&id);
            }
        }
    }

    fn submit_selection(&self, tracking: &mut InteractiveHighlights) {
        tracking
            .changes
            .retain(|_, (_, started)| started.elapsed() < overlay::CHANGE_DURATION);
        let mut marks: BTreeMap<_, _> = tracking
            .bounds
            .iter()
            .map(|(&id, &bounds)| {
                (
                    id,
                    Mark {
                        id,
                        bounds,
                        change: None,
                    },
                )
            })
            .collect();
        for (&id, &(bounds, started)) in &tracking.changes {
            marks
                .entry(id)
                .or_insert(Mark {
                    id,
                    bounds,
                    change: None,
                })
                .change = Some(started);
        }
        let marks: Vec<_> = marks.into_values().collect();
        if marks != tracking.submitted {
            if let Err(error) = self
                .overlay
                .show_selection(marks.clone(), tracking.selection.generation)
            {
                self.session.error(error);
            } else {
                tracking.submitted = marks;
            }
        }
    }

    fn track_interactive(&mut self, automation: &Automation, now: Instant) -> bool {
        let Some(mut tracking) = self.interactive.take() else {
            return false;
        };
        if !self.overlay.is_current(tracking.selection.generation) {
            return false;
        }
        let mut worked = false;
        if now >= tracking.hover_next
            && let Some(id) = tracking.selection.hover
        {
            self.sample_outline(automation, &mut tracking, id);
            tracking.hover_next = now + HOLD_INTERVAL;
            worked = true;
        }
        if now >= tracking.selected_next && !tracking.selected.is_empty() {
            let budget = Instant::now() + Duration::from_millis(8);
            for _ in 0..8 {
                let id = tracking.selected[tracking.cursor];
                self.sample_outline(automation, &mut tracking, id);
                tracking.cursor += 1;
                if tracking.cursor == tracking.selected.len() {
                    tracking.cursor = 0;
                    tracking.selected_next = Instant::now() + HOLD_INTERVAL;
                    break;
                }
                if Instant::now() >= budget {
                    break;
                }
            }
            worked = true;
        }
        if worked || !tracking.changes.is_empty() {
            self.submit_selection(&mut tracking);
        }
        self.interactive = Some(tracking);
        worked
    }

    fn track_highlight(&mut self, automation: &Automation, now: Instant) -> bool {
        let Some(mut held) = self.held.take() else {
            return false;
        };
        if !self.overlay.is_current(held.generation) {
            return false;
        }
        if now < held.next {
            self.held = Some(held);
            return false;
        }
        let until = Instant::now() + Duration::from_millis(8);
        for _ in 0..8 {
            let id = held.ids[held.cursor];
            match self.highlight_bounds(automation, id, false) {
                Ok(rect) => {
                    held.bounds.insert(id, rect);
                }
                Err(_) => {
                    held.bounds.remove(&id);
                }
            }
            held.cursor += 1;
            if held.cursor == held.ids.len() {
                held.cursor = 0;
                held.next = Instant::now() + HOLD_INTERVAL;
                let next: Vec<_> = held
                    .bounds
                    .iter()
                    .map(|(&id, &bounds)| (id, bounds))
                    .collect();
                if next != held.submitted {
                    match self.overlay.show(next.clone(), held.generation, None) {
                        Ok(_) => held.submitted = next,
                        Err(error) => self.session.error(error),
                    }
                }
                break;
            }
            if Instant::now() >= until {
                break;
            }
        }
        self.held = Some(held);
        true
    }

    fn invalidate(&mut self, id: ElementId) {
        self.invalidate_after(id, Instant::now());
    }

    fn invalidate_after(&mut self, id: ElementId, ready: Instant) {
        if self
            .highlighted
            .as_ref()
            .is_some_and(|(elements, _)| elements.iter().any(|&element| self.contains(id, element)))
        {
            self.clear_highlight();
        }
        self.session.0.index.mark_stale(id);
        if self.scans.contains_key(&id) {
            self.repeat.insert(id);
        }
        self.jobs.schedule(id, Priority::Dirty, ready);
    }

    fn clear_highlight(&mut self) {
        if let Some((_, generation)) = self.highlighted.take() {
            self.overlay.clear_if_current(generation);
        }
    }

    fn inspect(
        &mut self,
        automation: &Automation,
        id: ElementId,
        details: bool,
    ) -> Res<Inspection> {
        let (ui, element) = self.revalidate(automation, id)?;
        if let Some(root) = self.windows.get_mut(&element.window) {
            root.interval = self.config.reconcile_min;
            root.reconcile_at = root.reconcile_at.min(Instant::now() + root.interval);
        }
        let mut result = Inspection {
            element,
            properties: Vec::new(),
            patterns: Vec::new(),
        };
        if details {
            let extra = match automation.more_details(&ui) {
                Ok(extra) => extra,
                Err(error) => {
                    self.invalidate(result.element.parent.unwrap_or(result.element.window));
                    return Err(format!("Element {id} details unavailable: {error}"));
                }
            };
            result.properties = extra.properties;
            result.patterns = extra.patterns;
        }
        Ok(result)
    }

    fn revalidate(&mut self, automation: &Automation, id: ElementId) -> Res<(UIElement, Element)> {
        self.validate(automation, id, true)
    }

    fn validate(
        &mut self,
        automation: &Automation,
        id: ElementId,
        foreground: bool,
    ) -> Res<(UIElement, Element)> {
        let node = self.nodes.get(&id).ok_or("Unknown element ID.")?;
        let mut row = node.row.clone();
        let cache = if foreground {
            &automation.cache
        } else {
            &automation.tracking_cache
        };
        let ui = node
            .ui
            .build_updated_cache(cache)
            .map_err(platform::ui_error)
            .and_then(|ui| {
                let root = self.windows.get(&row.window).ok_or("The window closed.")?;
                platform::read_core(&ui, &mut row, root.handle)?;
                if !node.runtime.is_empty() {
                    let cached = platform::cached_runtime(&ui);
                    let runtime = if cached.is_empty() {
                        ui.get_runtime_id().map_err(platform::ui_error)?
                    } else {
                        cached
                    };
                    if runtime != node.runtime {
                        return Err("The element identity changed.".into());
                    }
                }
                platform::check_window(self.session.target(), root.handle)?;
                let root_ui = automation.root(root.handle)?;
                if !automation
                    .client
                    .compare_elements(&root_ui, &self.nodes[&row.window].ui)
                    .map_err(platform::ui_error)?
                {
                    return Err("The indexed window was replaced.".into());
                }
                if let Some(parent) = row.parent {
                    let current = automation
                        .walker(self.config.tree_view)
                        .get_parent(&ui)
                        .map_err(platform::ui_error)?;
                    if !automation
                        .client
                        .compare_elements(&current, &self.nodes[&parent].ui)
                        .map_err(platform::ui_error)?
                    {
                        return Err("The element moved out of its indexed branch.".into());
                    }
                }
                Ok(ui)
            });
        let ui = match ui {
            Ok(ui) => ui,
            Err(error) => {
                if foreground {
                    self.invalidate(row.parent.unwrap_or(row.window));
                }
                return Err(format!("Element {id} is unavailable: {error}"));
            }
        };
        let indexed = &self.nodes[&id].row;
        if foreground
            || row.name != indexed.name
            || row.automation_id != indexed.automation_id
            || row.control_type != indexed.control_type
            || row.visibility != indexed.visibility
        {
            row.validated_at = Some(SystemTime::now());
            self.nodes.get_mut(&id).unwrap().row = row.clone();
            self.session.0.index.publish([row.clone()]);
        }
        Ok((ui, row))
    }
}

fn outline_bounds(geometry: &platform::Geometry) -> Res<Bounds> {
    if geometry.visible == Some(false) {
        return Err("The element is off-screen.".into());
    }
    let bounds = geometry
        .bounds
        .ok_or("The element has no readable bounds.")?;
    if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
        return Err("The element has unusable bounds.".into());
    }
    Ok(bounds)
}

impl Drop for Attached {
    fn drop(&mut self) {
        self.clear_highlight();
        self.overlay
            .retain_watch_marks(self.session.id(), |_| false);
        if let Some(held) = &self.held {
            self.overlay.clear_if_current(held.generation);
        }
        if let Some(tracking) = &self.interactive {
            self.overlay.clear_if_current(tracking.selection.generation);
        }
    }
}

fn blank(id: ElementId, parent: Option<ElementId>, window: ElementId) -> Element {
    Element {
        id,
        parent,
        window,
        name: None,
        automation_id: None,
        control_type: None,
        visibility: Visibility::Unknown,
        discovered_at: SystemTime::now(),
        validated_at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scope;

    #[test]
    fn search_is_local_while_live_work_is_blocked_and_sessions_are_isolated() {
        let (sender, receiver) = mpsc::channel();
        let (entered, blocked) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let worker = thread::spawn(move || {
            let _ = receiver.recv().unwrap(); // Attach.
            let Command::Live(_, _, reply) = receiver.recv().unwrap() else {
                panic!("Expected a live request.");
            };
            entered.send(()).unwrap();
            resume.recv().unwrap();
            let _ = reply.send(Err("Previous session".into()));
        });
        let mut backend = Backend {
            sender,
            next_request: Arc::new(AtomicU64::new(1)),
            session: None,
            config: Config::default(),
            overlay: Overlay::new().unwrap(),
        };
        let target = Target {
            pid: 1,
            label: "Test".into(),
            scope: Scope::Window,
            born: 0,
            window: Some(1),
            spec: crate::TargetSpec::default(),
        };
        let first = backend.attach(target.clone()).unwrap();
        let mut row = blank(1, None, 1);
        row.name = Some("Save".into());
        first.0.index.publish([row]);
        let request = backend.inspect(1, false).unwrap();
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first.search("save").total, 1);
        assert!(matches!(
            request.reply.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        let next = backend.attach(target).unwrap();
        assert_ne!(request.session, next.id());
        assert_eq!(first.status().connection, Connection::Detached);
        assert_eq!(first.search("save").rows[0].1, Freshness::Stale);
        assert_eq!(next.search("save").total, 0);
        release.send(()).unwrap();
        worker.join().unwrap();
    }

    fn test_target(pid: u32, window: Option<isize>, born: u64) -> Target {
        Target {
            pid,
            label: "Test".into(),
            scope: if window.is_some() {
                Scope::Window
            } else {
                Scope::Process
            },
            born,
            window,
            spec: crate::TargetSpec::default(),
        }
    }

    #[test]
    fn targets_that_existed_before_the_loss_are_not_reattachment_candidates() {
        let seen = Seen {
            windows: [10].into(),
            pids: [1].into(),
            at: 500,
        };
        assert!(seen.includes(&test_target(1, Some(10), 100)));
        assert!(!seen.includes(&test_target(1, Some(11), 100)));
        assert!(seen.includes(&test_target(1, None, 100)));
        // A process created after the poll is new even when it reuses a PID.
        assert!(!seen.includes(&test_target(1, None, 600)));
        assert!(!seen.includes(&test_target(2, None, 100)));
    }

    #[test]
    fn the_client_adopts_the_session_that_replaced_a_reopened_target() {
        let (sender, _receiver) = mpsc::channel();
        let mut backend = Backend {
            sender,
            next_request: Arc::new(AtomicU64::new(1)),
            session: None,
            config: Config::default(),
            overlay: Overlay::new().unwrap(),
        };
        assert!(backend.poll_reattach().is_none());
        let first = backend.attach(test_target(1, None, 0)).unwrap();
        assert!(backend.poll_reattach().is_none());
        let second = Session::new(10, test_target(2, None, 1), Config::default());
        let third = Session::new(11, test_target(3, None, 2), Config::default());
        *second.0.successor.lock().unwrap() = Some(third.clone());
        *first.0.successor.lock().unwrap() = Some(second);
        assert_eq!(backend.poll_reattach().map(|s| s.id()), Some(third.id()));
        assert_eq!(backend.session().map(Session::id), Some(third.id()));
        assert!(backend.poll_reattach().is_none());
    }

    #[test]
    fn waiting_sessions_are_not_live() {
        assert!(Connection::Indexing.is_live());
        assert!(Connection::Current.is_live());
        assert!(!Connection::Waiting.is_live());
        assert!(!Connection::Unavailable.is_live());
        assert!(!Connection::Detached.is_live());
    }
}

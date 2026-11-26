use crate::platform::{self, Automation, Target};
use crate::scheduler::{Priority, Scheduler};
use crate::{Element, ElementId, Index, Results};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use uiautomation::UIElement;

type Res<T> = Result<T, String>;
const WINDOW_POLL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    Indexing,
    Refreshing,
    Current,
    Unavailable,
    Detached,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub connection: Connection,
    pub partial: bool,
    pub indexed: usize,
    pub pending: usize,
    pub error: Option<String>,
}

#[derive(Debug)]
pub struct Inspection {
    pub element: Element,
    pub properties: Vec<(&'static str, Option<String>)>,
    pub patterns: Vec<String>,
}

#[derive(Debug)]
pub enum LiveReply {
    Inspection(Inspection),
    RefreshQueued,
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
}

impl Session {
    pub fn id(&self) -> u64 {
        self.0.id
    }
    pub fn target(&self) -> &Target {
        &self.0.target
    }
    pub fn search(&self, query: &str) -> Results {
        self.0.index.search(query)
    }
    pub fn children(&self, parent: Option<ElementId>) -> Results {
        self.0.index.children(parent)
    }
    pub fn element(&self, id: ElementId) -> Option<Arc<Element>> {
        self.0.index.element(id)
    }

    pub fn status(&self) -> Status {
        let mut status = self.0.status.lock().unwrap().clone();
        status.indexed = self.0.index.len();
        status
    }

    fn close(&self, state: Connection, error: Option<String>) {
        self.0.index.disconnect();
        let mut status = self.0.status.lock().unwrap();
        status.connection = state;
        status.partial = true;
        status.pending = 0;
        status.error = error;
    }
}

enum Operation {
    Inspect(ElementId, bool),
    Refresh(Option<ElementId>),
}

enum Command {
    Attach(Session),
    Detach,
    Live(u64, Operation, mpsc::Sender<Res<LiveReply>>),
    Shutdown,
}

pub struct Backend {
    sender: mpsc::Sender<Command>,
    next_request: AtomicU64,
    session: Option<Session>,
}

impl Backend {
    pub fn new() -> Res<Self> {
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("uia-mta".into())
            .spawn(move || run(receiver))
            .map_err(|error| format!("Starting UIA worker: {error}"))?;
        Ok(Self {
            sender,
            next_request: AtomicU64::new(1),
            session: None,
        })
    }

    pub fn targets(&self) -> Res<Vec<Target>> {
        platform::targets()
    }
    pub fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    pub fn attach(&mut self, target: Target) -> Res<Session> {
        if let Some(old) = self.session.take() {
            old.close(Connection::Detached, None);
        }
        let session = Session(Arc::new(SessionData {
            id: self.next_request.fetch_add(1, Ordering::Relaxed),
            target,
            index: Index::default(),
            status: Mutex::new(Status {
                connection: Connection::Indexing,
                partial: true,
                indexed: 0,
                pending: 0,
                error: None,
            }),
        }));
        self.send(Command::Attach(session.clone()))?;
        self.session = Some(session.clone());
        Ok(session)
    }

    pub fn detach(&mut self) -> Res<()> {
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
        if let Some(old) = self.session.take() {
            old.close(Connection::Detached, None);
        }
        let _ = self.send(Command::Shutdown);
    }
}

struct Node {
    ui: UIElement,
    row: Element,
    runtime: Vec<i32>,
}

struct Root {
    handle: isize,
    complete: bool,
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
}

struct Attached {
    session: Session,
    next_id: ElementId,
    windows: BTreeMap<ElementId, Root>,
    nodes: BTreeMap<ElementId, Node>,
    identities: HashMap<(ElementId, Vec<i32>), Vec<ElementId>>,
    jobs: Scheduler,
    scans: BTreeMap<ElementId, Scan>,
    failures: BTreeMap<ElementId, (u32, String)>,
    next_poll: Instant,
}

fn run(receiver: mpsc::Receiver<Command>) {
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
            if !handle(command, &automation, &mut active) {
                break;
            }
            if !turns.is_multiple_of(8) {
                turns = turns.wrapping_add(1);
                continue;
            }
        }
        turns = turns.wrapping_add(1);
        if let (Ok(automation), Some(attached)) = (&automation, &mut active) {
            if attached.session.status().connection == Connection::Detached {
                active = None;
                continue;
            }
            scan_turns = scan_turns.wrapping_add(1);
            if attached.tick(automation, scan_turns.is_multiple_of(8)) {
                continue;
            }
        }
        if command_is_closed(&receiver, &automation, &mut active) {
            break;
        }
    }
}

fn command_is_closed(
    receiver: &mpsc::Receiver<Command>,
    automation: &Res<Automation>,
    active: &mut Option<Attached>,
) -> bool {
    match receiver.recv_timeout(Duration::from_millis(60)) {
        Ok(command) => !handle(command, automation, active),
        Err(mpsc::RecvTimeoutError::Disconnected) => true,
        Err(mpsc::RecvTimeoutError::Timeout) => false,
    }
}

fn handle(command: Command, automation: &Res<Automation>, active: &mut Option<Attached>) -> bool {
    match command {
        Command::Attach(session) => {
            if automation.is_ok() {
                *active = Some(Attached::new(session));
            } else if let Err(error) = automation {
                session.close(Connection::Unavailable, Some(error.clone()));
            }
        }
        Command::Detach => *active = None,
        Command::Live(id, operation, sender) => {
            let result = match (automation, active.as_mut().filter(|a| a.session.id() == id)) {
                (Ok(automation), Some(attached))
                    if !matches!(
                        attached.session.status().connection,
                        Connection::Detached | Connection::Unavailable
                    ) =>
                {
                    attached.live(automation, operation)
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
    fn new(session: Session) -> Self {
        Self {
            session,
            next_id: 1,
            windows: BTreeMap::new(),
            nodes: BTreeMap::new(),
            identities: HashMap::new(),
            jobs: Scheduler::default(),
            scans: BTreeMap::new(),
            failures: BTreeMap::new(),
            next_poll: Instant::now(),
        }
    }

    fn allocate(&mut self) -> ElementId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn update_status(&self) {
        let mut status = self.session.0.status.lock().unwrap();
        if matches!(
            status.connection,
            Connection::Unavailable | Connection::Detached
        ) {
            return;
        }
        status.partial =
            self.windows.is_empty() || self.windows.values().any(|root| !root.complete);
        status.pending = self.jobs.len();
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
    }

    fn topology(&mut self, now: Instant) -> Res<()> {
        self.next_poll = now + WINDOW_POLL;
        let target = self.session.target();
        let pid = target.pid;
        let selected = target.window;
        if platform::process_info(pid, false).map(|(born, _)| born) != Some(target.born) {
            self.session.close(
                Connection::Unavailable,
                Some("The target process exited or restarted.".into()),
            );
            return Ok(());
        }
        let found: Vec<_> = platform::enumerate()?
            .into_iter()
            .filter(|w| w.pid == pid && selected.is_none_or(|handle| handle == w.handle))
            .collect();
        if selected.is_some() && found.is_empty() {
            self.session.close(
                Connection::Unavailable,
                Some("The selected window closed.".into()),
            );
            return Ok(());
        }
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
            .replace_branch(branch, Vec::new())
            .into_iter()
            .chain([branch])
        {
            self.remove_node(id);
        }
    }

    fn remove_node(&mut self, id: ElementId) {
        self.jobs.remove(id);
        self.scans.remove(&id);
        self.failures.remove(&id);
        if let Some(old) = self.nodes.remove(&id) {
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
        if matches!(
            self.session.status().connection,
            Connection::Unavailable | Connection::Detached
        ) {
            return false;
        }
        let now = Instant::now();
        if now >= self.next_poll {
            match self.topology(now) {
                Ok(()) => {
                    self.failures.remove(&0);
                }
                Err(error) => {
                    self.failures.insert(0, (1, error));
                }
            }
            self.update_status();
            return true;
        }
        let Some((branch, priority)) = self.jobs.pop(now, oldest) else {
            return false;
        };
        match self.step(automation, branch) {
            Ok(true) => {
                self.failures.remove(&branch);
            }
            Ok(false) => self.jobs.schedule(branch, priority, Instant::now()),
            Err(error) => {
                self.scans.remove(&branch);
                self.session.0.index.mark_stale(branch);
                let attempts = self
                    .failures
                    .get(&branch)
                    .map_or(1, |(count, _)| count.saturating_add(1));
                self.failures
                    .insert(branch, (attempts, format!("Branch {branch}: {error}")));
                let delay = Duration::from_millis(250 * (1 << attempts.min(6)));
                self.jobs.schedule(branch, priority, Instant::now() + delay);
            }
        }
        self.update_status();
        true
    }

    fn begin(&self, automation: &Automation, branch: ElementId) -> Res<Scan> {
        let index = &self.session.0.index;
        let (node, progressive) = if let Some(root) = self.windows.get(&branch) {
            let ui = automation.root(root.handle)?;
            let mut row = index
                .element(branch)
                .map(|row| (*row).clone())
                .unwrap_or_else(|| blank(branch, None, branch));
            platform::read_core(&ui, &mut row)?;
            (
                Node {
                    runtime: Vec::new(),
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
            platform::read_core(&ui, &mut row)?;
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
        })
    }

    fn step(&mut self, automation: &Automation, branch: ElementId) -> Res<bool> {
        let started = self.scans.remove(&branch);
        let mut scan = match started {
            Some(scan) => scan,
            None => self.begin(automation, branch)?,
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
            let Some(ui) = automation.next(anchor, cursor.previous.is_some())? else {
                scan.queue.pop_front();
                if Instant::now() >= budget {
                    break;
                }
                continue;
            };
            cursor.previous = Some(ui.clone());
            let parent_id = parent.row.id;
            let window = parent.row.window;
            let runtime = ui.get_runtime_id().unwrap_or_default();
            let mut row = blank(0, Some(parent_id), window);
            platform::read_core(&ui, &mut row)?;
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
        if !scan.queue.is_empty() {
            self.scans.insert(branch, scan);
            return Ok(false);
        }
        self.finish(scan);
        if let Some(root) = self.windows.get_mut(&branch) {
            root.complete = true;
        }
        Ok(true)
    }

    fn finish(&mut self, scan: Scan) {
        let rows = scan.staged.values().map(|node| node.row.clone()).collect();
        for id in self.session.0.index.replace_branch(scan.branch, rows) {
            self.remove_node(id);
        }
        for (_, node) in scan.staged {
            self.remember(node);
        }
    }

    fn live(&mut self, automation: &Automation, operation: Operation) -> Res<LiveReply> {
        match operation {
            Operation::Inspect(id, details) => self
                .inspect(automation, id, details)
                .map(LiveReply::Inspection),
            Operation::Refresh(branch) => {
                let branches = match branch {
                    Some(id) if self.nodes.contains_key(&id) => vec![id],
                    Some(_) => return Err("Unknown element ID.".into()),
                    None => self.windows.keys().copied().collect(),
                };
                for id in branches {
                    self.invalidate(id);
                }
                self.update_status();
                Ok(LiveReply::RefreshQueued)
            }
        }
    }

    fn invalidate(&mut self, id: ElementId) {
        self.session.0.index.mark_stale(id);
        self.jobs.schedule(id, Priority::Dirty, Instant::now());
    }

    fn inspect(
        &mut self,
        automation: &Automation,
        id: ElementId,
        details: bool,
    ) -> Res<Inspection> {
        let (ui, element) = self.revalidate(automation, id)?;
        let mut result = Inspection {
            element,
            properties: Vec::new(),
            patterns: Vec::new(),
        };
        if details {
            result.properties = platform::more_details(&ui);
            result.patterns = platform::patterns(&ui);
        }
        Ok(result)
    }

    fn revalidate(&mut self, automation: &Automation, id: ElementId) -> Res<(UIElement, Element)> {
        let node = self.nodes.get(&id).ok_or("Unknown element ID.")?;
        let mut row = node.row.clone();
        let ui = node
            .ui
            .build_updated_cache(&automation.cache)
            .map_err(platform::ui_error)
            .and_then(|ui| {
                platform::read_core(&ui, &mut row)?;
                if !node.runtime.is_empty()
                    && ui.get_runtime_id().map_err(platform::ui_error)? != node.runtime
                {
                    return Err("The element identity changed.".into());
                }
                let root = self.windows.get(&row.window).ok_or("The window closed.")?;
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
                        .walker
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
                self.invalidate(row.parent.unwrap_or(row.window));
                return Err(format!("Element {id} is unavailable: {error}"));
            }
        };
        row.validated_at = Some(SystemTime::now());
        self.nodes.get_mut(&id).unwrap().row = row.clone();
        self.session.0.index.publish([row.clone()]);
        Ok((ui, row))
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
        discovered_at: SystemTime::now(),
        validated_at: None,
    }
}

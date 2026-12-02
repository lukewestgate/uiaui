use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Emitter, Manager, State};
use uiaui_core::{
    Backend, Config, Diagnostics, Element, Freshness, FreshnessFilter, LiveReply, Match,
    OverlayStyle, Picker, PickerMode, Request, Scope, SearchFilter, SearchOrder, Session, Status,
    Target, TargetSpec, TreeView, Visibility, WatchOptions, WatchStream,
};

pub mod picker;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct PickerKey {
    code: u8,
    label: String,
}

impl Default for PickerKey {
    fn default() -> Self {
        Self {
            code: 17,
            label: "Ctrl".into(),
        }
    }
}

impl PickerKey {
    fn valid(&self) -> bool {
        matches!(self.code, 8..=254)
            && self.code != 27
            && !self.label.trim().is_empty()
            && self.label.chars().count() <= 32
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    tree_view: TreeView,
    background: bool,
    events: bool,
    reconnect: bool,
    reopen_last_target: bool,
    reconcile_min: u64,
    reconcile_max: u64,
    highlight_color: String,
    highlight_thickness: u8,
    highlight_labels: bool,
    highlight_selection: bool,
    element_picking: bool,
    picker_key: PickerKey,
    restore_window: bool,
    restore_panels: bool,
    confirm_disconnect: bool,
    restore_target_picker: bool,
    target_query: String,
    target_scope: String,
    match_mode: String,
    search_field: String,
    sort: String,
    full_ids: bool,
    theme: String,
    text_scale: u16,
    reduce_motion: bool,
    tree_width: u16,
    details_width: u16,
    show_tree: bool,
    show_details: bool,
    geometry: Option<Geometry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Geometry {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            tree_view: TreeView::Raw,
            background: true,
            events: true,
            reconnect: true,
            reopen_last_target: false,
            reconcile_min: 10,
            reconcile_max: 120,
            highlight_color: "#ffea40".into(),
            highlight_thickness: 3,
            highlight_labels: false,
            highlight_selection: true,
            element_picking: false,
            picker_key: PickerKey::default(),
            restore_window: true,
            restore_panels: true,
            confirm_disconnect: true,
            restore_target_picker: false,
            target_query: String::new(),
            target_scope: "process".into(),
            match_mode: "fuzzy".into(),
            search_field: "both".into(),
            sort: "relevance".into(),
            full_ids: false,
            theme: "dark".into(),
            text_scale: 100,
            reduce_motion: false,
            tree_width: 260,
            details_width: 380,
            show_tree: true,
            show_details: true,
            geometry: None,
        }
    }
}

impl Preferences {
    fn core(&self) -> Config {
        Config {
            reconcile_min: Duration::from_secs(self.reconcile_min),
            reconcile_max: Duration::from_secs(self.reconcile_max),
            tree_view: self.tree_view,
            background: self.background,
            events: self.events,
            reconnect: self.reconnect,
        }
    }

    fn overlay(&self) -> Result<OverlayStyle> {
        let color = self
            .highlight_color
            .strip_prefix('#')
            .filter(|s| s.len() == 6)
            .ok_or("Use a six-digit highlight color.")?;
        let color =
            u32::from_str_radix(color, 16).map_err(|_| "Use a six-digit highlight color.")?;
        if !(1..=12).contains(&self.highlight_thickness) {
            return Err("Thickness must be 1–12 pixels.".into());
        }
        Ok(OverlayStyle {
            rgb: [(color >> 16) as u8, (color >> 8) as u8, color as u8],
            thickness: self.highlight_thickness,
            labels: self.highlight_labels,
            reduce_motion: self.reduce_motion,
        })
    }
}

pub struct Desktop {
    backend: Mutex<Backend>,
    catalog: Mutex<Catalog>,
    preferences: Mutex<Preferences>,
    watch_streams: Mutex<BTreeMap<u64, WatchRelay>>,
    picker: Mutex<Result<Picker>>,
    recent: Mutex<Vec<TargetSpec>>,
    path: PathBuf,
}

const RECENT_LIMIT: usize = 8;

/// Whether two specs name the same remembered target, so the list keeps one entry for it.
fn same_recent(a: &TargetSpec, b: &TargetSpec) -> bool {
    a.scope == b.scope
        && a.executable.eq_ignore_ascii_case(&b.executable)
        && a.app_id == b.app_id
        && a.class == b.class
        && (a.scope == Scope::Process || a.title == b.title)
}

fn remember(recent: &mut Vec<TargetSpec>, spec: &TargetSpec) -> bool {
    if recent.first() == Some(spec) {
        return false;
    }
    recent.retain(|item| !same_recent(item, spec));
    recent.insert(0, spec.clone());
    recent.truncate(RECENT_LIMIT);
    true
}

struct WatchRelay {
    session: u64,
    request: u64,
    stream: WatchStream,
}

#[derive(Default)]
struct Catalog {
    version: u64,
    targets: Vec<Target>,
}

impl Desktop {
    pub fn load(app: &AppHandle) -> Result<Self> {
        let path = app
            .path()
            .app_config_dir()
            .map_err(|e| e.to_string())?
            .join("settings.json");
        let mut preferences: Preferences = std::fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let backend = match Backend::with_config(preferences.core()) {
            Ok(backend) => backend,
            Err(_) => {
                preferences = Preferences::default();
                Backend::new()?
            }
        };
        backend.overlay_style(preferences.overlay().unwrap_or_default());
        if !preferences.picker_key.valid() {
            preferences.picker_key = PickerKey::default();
        }
        let picker = Picker::start(Some(preferences.picker_key.code));
        let recent = std::fs::read(path.with_file_name("recent-targets.json"))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Ok(Self {
            backend: Mutex::new(backend),
            catalog: Mutex::new(Catalog::default()),
            preferences: Mutex::new(preferences),
            watch_streams: Mutex::new(BTreeMap::new()),
            picker: Mutex::new(picker),
            recent: Mutex::new(recent),
            path,
        })
    }

    /// Moves the target to the front of the recent targets and saves the list.
    fn remember(&self, spec: &TargetSpec) {
        let mut recent = self.recent.lock().unwrap();
        if remember(&mut recent, spec) {
            self.save_recent(&recent);
        }
    }

    fn save_recent(&self, recent: &[TargetSpec]) {
        let path = self.path.with_file_name("recent-targets.json");
        if let (Some(directory), Ok(bytes)) = (path.parent(), serde_json::to_vec_pretty(recent)) {
            let _ = std::fs::create_dir_all(directory).and_then(|()| std::fs::write(&path, bytes));
        }
    }

    fn stop_picker(&self, backend: &Backend) {
        if let Ok(picker) = &mut *self.picker.lock().unwrap() {
            picker.set_mode(backend, PickerMode::Off);
        }
    }

    fn session(&self, expected: u64) -> Result<Session> {
        self.backend
            .lock()
            .unwrap()
            .session()
            .filter(|s| s.id() == expected)
            .cloned()
            .ok_or_else(|| "The target session changed.".into())
    }
}

#[derive(Clone, Serialize)]
pub struct Reattached {
    previous: u64,
    pulse: Pulse,
    target: TargetRow,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Pulse {
    pub session: u64,
    pub revision: u64,
    pub status: Status,
    pub last_update: Option<SystemTime>,
}

fn pulse_for(session: &Session) -> Pulse {
    Pulse {
        session: session.id(),
        revision: session.revision(),
        status: session.status(),
        last_update: session.last_update(),
    }
}

pub fn start_events(app: AppHandle) {
    let relay = app.clone();
    std::thread::spawn(move || {
        while relay.get_webview_window("main").is_some() {
            let mut updates = Vec::new();
            relay
                .state::<Desktop>()
                .watch_streams
                .lock()
                .unwrap()
                .retain(|_, watch| {
                    if !watch.stream.is_active() {
                        return false;
                    }
                    for update in watch.stream.updates.try_iter() {
                        updates.push((watch.session, watch.request, update));
                    }
                    true
                });
            for (session, watcher, update) in updates {
                let _ = relay.emit(
                    "watch-change",
                    serde_json::json!({ "session": session, "watcher": watcher, "update": update }),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    std::thread::spawn(move || {
        let mut previous = None;
        let mut previous_highlights = None;
        let mut remembered = 0;
        while app.get_webview_window("main").is_some() {
            let state = app.state::<Desktop>();
            let (session, reattached) = {
                let mut backend = state.backend.lock().unwrap();
                let old = backend.session().map(Session::id);
                let reattached = backend.poll_reattach().zip(old);
                if reattached.is_some() {
                    state.stop_picker(&backend);
                }
                (backend.session().cloned(), reattached)
            };
            if let Some(session) = &session
                && session.id() != remembered
            {
                remembered = session.id();
                state.remember(session.target().spec());
            }
            if let Some((session, previous)) = reattached {
                let _ = app.emit(
                    "target-reattached",
                    Reattached {
                        previous,
                        pulse: pulse_for(&session),
                        target: TargetRow::new(
                            session.target(),
                            format!("reattached-{}", session.id()),
                        ),
                    },
                );
            }
            let current = session.as_ref().map(pulse_for);
            if current != previous {
                let _ = app.emit("inspector-pulse", &current);
                previous = current;
            }
            let highlights = session
                .as_ref()
                .map(|session| (session.id(), session.highlight_status()));
            if highlights != previous_highlights {
                let _ = app.emit("highlight-status", &highlights);
                previous_highlights = highlights;
            }
            std::thread::sleep(Duration::from_millis(180));
        }
    });
}

#[derive(Clone, Serialize)]
pub struct TargetRow {
    key: String,
    pid: u32,
    name: String,
    scope: &'static str,
}

impl TargetRow {
    pub fn new(target: &Target, key: String) -> Self {
        Self {
            key,
            pid: target.pid,
            name: target.label.clone(),
            scope: scope_name(target.scope),
        }
    }
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Process => "process",
        Scope::Window => "window",
    }
}

#[tauri::command]
pub async fn targets(app: AppHandle) -> Result<Vec<TargetRow>> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Desktop>();
        let mut catalog = state.catalog.lock().unwrap();
        catalog.targets = state.backend.lock().unwrap().targets()?;
        catalog.version += 1;
        Ok(catalog
            .targets
            .iter()
            .enumerate()
            .map(|(index, target)| TargetRow::new(target, format!("{}-{index}", catalog.version)))
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn attach(state: State<Desktop>, key: String) -> Result<Pulse> {
    let (version, index) = key
        .split_once('-')
        .ok_or("Choose a target from the current list.")?;
    let index: usize = index
        .parse()
        .map_err(|_| "Choose a target from the current list.")?;
    let catalog = state.catalog.lock().unwrap();
    if version != catalog.version.to_string() {
        return Err("The target list changed. Choose a target again.".into());
    }
    let target = catalog
        .targets
        .get(index)
        .cloned()
        .ok_or("The target is unavailable.")?;
    let mut backend = state.backend.lock().unwrap();
    backend.validate_target(&target)?;
    state.stop_picker(&backend);
    backend.attach(target).map(|session| pulse_for(&session))
}

#[derive(Serialize)]
pub struct RecentRow {
    index: usize,
    name: String,
    scope: &'static str,
    executable: String,
    /// "running", "missing", or "ambiguous".
    state: &'static str,
}

#[tauri::command]
pub async fn recent_targets(app: AppHandle) -> Result<Vec<RecentRow>> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Desktop>();
        let recent = state.recent.lock().unwrap().clone();
        let running = state.backend.lock().unwrap().targets()?;
        Ok(recent
            .iter()
            .enumerate()
            .map(|(index, spec)| RecentRow {
                index,
                name: if spec.title.is_empty() {
                    spec.describe()
                } else {
                    spec.title.clone()
                },
                scope: scope_name(spec.scope),
                executable: spec.executable.clone(),
                state: match spec.resolve(running.clone(), Target::spec) {
                    Match::Found(_) => "running",
                    Match::Missing => "missing",
                    Match::Ambiguous(_) => "ambiguous",
                },
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct Attached {
    pulse: Pulse,
    target: TargetRow,
}

#[tauri::command]
pub async fn attach_recent(app: AppHandle, index: usize) -> Result<Attached> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Desktop>();
        let spec = state
            .recent
            .lock()
            .unwrap()
            .get(index)
            .cloned()
            .ok_or("The recent target list changed.")?;
        let target = match state.backend.lock().unwrap().resolve(&spec)? {
            Match::Found(target) => target,
            Match::Missing => return Err(format!("{} is not running.", spec.describe())),
            Match::Ambiguous(_) => {
                return Err(format!(
                    "Several running targets match {}. Choose one from the list.",
                    spec.describe()
                ));
            }
        };
        let mut backend = state.backend.lock().unwrap();
        backend.validate_target(&target)?;
        state.stop_picker(&backend);
        let session = backend.attach(target)?;
        Ok(Attached {
            pulse: pulse_for(&session),
            target: TargetRow::new(session.target(), format!("recent-{}", session.id())),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn forget_recent(state: State<Desktop>, index: usize) {
    let mut recent = state.recent.lock().unwrap();
    if index < recent.len() {
        recent.remove(index);
        state.save_recent(&recent);
    }
}

#[cfg(test)]
#[test]
fn recent_targets_keep_one_entry_per_target_and_the_newest_first() {
    let spec = |scope, title: &str| TargetSpec {
        scope,
        executable: "notepad.exe".into(),
        title: title.into(),
        ..TargetSpec::default()
    };
    let mut recent = Vec::new();
    assert!(remember(&mut recent, &spec(Scope::Process, "notepad.exe")));
    assert!(remember(
        &mut recent,
        &spec(Scope::Window, "a.txt - Notepad")
    ));
    assert!(!remember(
        &mut recent,
        &spec(Scope::Window, "a.txt - Notepad")
    ));
    let mut renamed = spec(Scope::Process, "notepad.exe");
    renamed.path = Some(r"C:\Windows\notepad.exe".into());
    assert!(remember(&mut recent, &renamed));
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0], renamed);
    for i in 0..20 {
        remember(&mut recent, &spec(Scope::Window, &i.to_string()));
    }
    assert_eq!(recent.len(), RECENT_LIMIT);
    assert_eq!(recent[0].title, "19");
}

#[tauri::command]
pub fn set_highlights(
    state: State<Desktop>,
    session: u64,
    revision: u64,
    selected: BTreeSet<u64>,
    hover: Option<u64>,
) -> Result<()> {
    let backend = state.backend.lock().unwrap();
    if backend
        .session()
        .is_none_or(|active| active.id() != session)
    {
        return Err("The target session changed.".into());
    }
    backend.set_highlights(revision, selected, hover)
}

#[tauri::command]
pub fn detach(state: State<Desktop>) -> Result<()> {
    let mut backend = state.backend.lock().unwrap();
    state.stop_picker(&backend);
    backend.detach()
}

#[derive(Serialize)]
pub struct Snapshot {
    session: u64,
    revision: u64,
    rows: Vec<(Element, Freshness)>,
    status: Status,
    last_update: Option<SystemTime>,
}

#[tauri::command]
pub async fn snapshot(app: AppHandle, session: u64) -> Result<Snapshot> {
    let active = app.state::<Desktop>().session(session)?;
    tauri::async_runtime::spawn_blocking(move || Snapshot {
        session,
        revision: active.revision(),
        status: active.status(),
        last_update: active.last_update(),
        rows: active
            .snapshot()
            .into_iter()
            .map(|(row, state)| ((*row).clone(), state))
            .collect(),
    })
    .await
    .map_err(|error| error.to_string())
}

#[derive(Serialize)]
pub struct SearchResponse {
    session: u64,
    ids: Vec<u64>,
}

#[derive(Deserialize)]
pub struct SearchOptions {
    field: String,
    exact: bool,
    types: Vec<String>,
    windows: Vec<u64>,
    freshness: Option<FreshnessFilter>,
    visibility: Option<Visibility>,
    unavailable: Vec<u64>,
    order: SearchOrder,
}

impl SearchOptions {
    fn filter<'a>(&'a self, text: &'a str) -> (&'a str, SearchFilter<'a>) {
        let query = text.trim();
        let filter = SearchFilter {
            exact: self.exact,
            types: self.types.iter().map(String::as_str).collect(),
            windows: self.windows.clone(),
            freshness: self.freshness,
            visibility: self.visibility,
            unavailable: &self.unavailable,
            ..SearchFilter::default()
        };
        match (self.field.as_str(), query.is_empty()) {
            ("name", false) => (
                "",
                SearchFilter {
                    name: Some(query),
                    ..filter
                },
            ),
            ("aid", false) => (
                "",
                SearchFilter {
                    aid: Some(query),
                    ..filter
                },
            ),
            _ => (query, filter),
        }
    }
}

#[cfg(test)]
#[test]
fn desktop_search_options_map_to_shared_filters() {
    let options: SearchOptions = serde_json::from_value(serde_json::json!({
        "field": "name",
        "exact": true,
        "types": ["Button", "Edit"],
        "windows": [1, 2],
        "freshness": "unavailable",
        "visibility": "off-screen",
        "unavailable": [9],
        "order": "aid"
    }))
    .unwrap();
    let (query, filter) = options.filter(" Save ");
    assert_eq!(query, "");
    assert_eq!(options.order, SearchOrder::AutomationId);
    assert_eq!(
        filter,
        SearchFilter {
            name: Some("Save"),
            exact: true,
            types: vec!["Button", "Edit"],
            windows: vec![1, 2],
            freshness: Some(FreshnessFilter::Unavailable),
            visibility: Some(Visibility::OffScreen),
            unavailable: &[9],
            ..SearchFilter::default()
        }
    );
    assert_eq!(options.filter(" ").1.name, None);
}

#[tauri::command]
pub async fn search(
    app: AppHandle,
    session: u64,
    text: String,
    options: SearchOptions,
) -> Result<SearchResponse> {
    let active = app.state::<Desktop>().session(session)?;
    tauri::async_runtime::spawn_blocking(move || {
        let (query, filter) = options.filter(&text);
        let mut results = active.search_with(query, filter);
        results.sort(options.order);
        SearchResponse {
            session,
            ids: results.rows.into_iter().map(|(row, _)| row.id).collect(),
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Action {
    Inspect {
        id: u64,
        details: bool,
    },
    Highlight {
        id: u64,
        hold: bool,
    },
    ClearHighlight,
    Refresh {
        id: Option<u64>,
    },
    Watch {
        id: u64,
        fields: Vec<String>,
        interval: Option<u64>,
    },
    Watches,
    Unwatch {
        id: Option<u64>,
    },
}

#[derive(Serialize)]
pub struct ActionResponse {
    session: u64,
    request: u64,
    result: Option<LiveReply>,
}

#[tauri::command]
pub async fn act(app: AppHandle, session: u64, action: Action) -> Result<ActionResponse> {
    let (request, stream) = {
        let state = app.state::<Desktop>();
        let backend = state.backend.lock().unwrap();
        if backend
            .session()
            .is_none_or(|active| active.id() != session)
        {
            return Err("The target session changed.".into());
        }
        match action {
            Action::Inspect { id, details } => (backend.inspect(id, details)?, None),
            Action::Highlight { id, hold: true } => (backend.hold_highlight(vec![id])?, None),
            Action::Highlight { id, hold: false } => (backend.highlight(id)?, None),
            Action::ClearHighlight => {
                backend.clear_highlight();
                return Ok(ActionResponse {
                    session,
                    request: 0,
                    result: None,
                });
            }
            Action::Refresh { id } => (backend.refresh(id)?, None),
            Action::Watch {
                id,
                fields,
                interval,
            } => {
                let (request, stream) = backend.watch(
                    id,
                    WatchOptions::new(fields, interval.map(Duration::from_millis))?,
                )?;
                (request, Some(stream))
            }
            Action::Watches => (backend.watches()?, None),
            Action::Unwatch { id } => (backend.unwatch(id)?, None),
        }
    };
    let id = request.id;
    let result = tauri::async_runtime::spawn_blocking(move || wait_reply(request))
        .await
        .map_err(|e| e.to_string())??;
    app.state::<Desktop>().session(session)?;
    if let (Some(stream), LiveReply::Watching(info)) = (stream, &result) {
        let state = app.state::<Desktop>();
        let mut streams = state.watch_streams.lock().unwrap();
        if streams
            .get(&info.element)
            .is_none_or(|previous| previous.request < id)
        {
            streams.insert(
                info.element,
                WatchRelay {
                    session,
                    request: id,
                    stream,
                },
            );
        }
    }
    Ok(ActionResponse {
        session,
        request: id,
        result: Some(result),
    })
}

fn wait_reply(request: Request) -> Result<LiveReply> {
    request
        .reply
        .recv()
        .map_err(|_| "The UIA worker stopped.".to_owned())?
}

#[tauri::command]
pub fn diagnostics(state: State<Desktop>, session: u64) -> Result<Diagnostics> {
    Ok(state.session(session)?.diagnostics())
}

#[tauri::command]
pub fn preferences(state: State<Desktop>) -> Preferences {
    state.preferences.lock().unwrap().clone()
}

#[tauri::command]
pub fn save_preferences(state: State<Desktop>, value: Preferences) -> Result<Option<Pulse>> {
    let overlay = value.overlay()?;
    if !value.picker_key.valid() {
        return Err("Choose a valid picker key. Escape is reserved for cancelling.".into());
    }
    let path = &state.path;
    let directory = path.parent().ok_or("Settings directory is unavailable.")?;
    let mut preferences = state.preferences.lock().unwrap();
    let mut backend = state.backend.lock().unwrap();
    let rebuild = preferences.tree_view != value.tree_view;
    let config = value.core();
    if config.reconcile_min.is_zero()
        || config.reconcile_max < config.reconcile_min
        || value.reconcile_max > 86_400
    {
        return Err(
            "The reconciliation intervals must satisfy 1 ≤ minimum ≤ maximum ≤ 86400 seconds."
                .into(),
        );
    }
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let temporary = path.with_extension("tmp");
    let bytes = serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?;
    std::fs::write(&temporary, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(temporary, path).map_err(|e| e.to_string())?;
    backend.configure(config)?;
    backend.overlay_style(overlay);
    if let Ok(picker) = &mut *state.picker.lock().unwrap() {
        picker.set_key(value.picker_key.code);
    }
    *preferences = value;
    if rebuild && let Some(target) = backend.session().map(|session| session.target().clone()) {
        state.stop_picker(&backend);
        return backend
            .attach(target)
            .map(|session| Some(pulse_for(&session)));
    }
    Ok(None)
}

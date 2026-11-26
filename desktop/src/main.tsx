import { useEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from "react";
import { createRoot } from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import { availableMonitors, getCurrentWindow, PhysicalPosition, PhysicalSize } from "@tauri-apps/api/window";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { api, arrangeRows, defaults, filtersFor, flattenTree, label, timestamp,
  type Diagnostic, type ElementRow, type Entry, type Filters, type Inspection, type LiveAction,
  type Preferences, type Pulse, type Scope, type Target, type WatchEvent, type WatchInfo, type WatchUpdate } from "./model";
import { ActionButton, Badge, DetailPanel, DiagnosticsPage, ElementPanelMenu, FiltersPopover, Menubar, ResultItem,
  SettingsPage, TargetPicker, TreeItem, VirtualRows, sortOptions, type Actions } from "./views";
import "./styles.css";

type Page = "targets" | "inspector" | "settings" | "diagnostics";
type Prompt = { title: string; body: string; confirm?: string; run?: () => void };

function Dialog({ value, close }: { value: Prompt; close: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => { ref.current?.showModal(); }, []);
  return <dialog ref={ref} onCancel={event => { event.preventDefault(); close(); }} aria-labelledby="dialog-title">
    <h2 id="dialog-title">{value.title}</h2><p>{value.body}</p><footer>
      <button autoFocus onClick={close}>{value.run ? "Cancel" : "Close"}</button>
      {value.run && <button className="primary" onClick={() => { close(); value.run?.(); }}>{value.confirm || "Confirm"}</button>}
    </footer>
  </dialog>;
}

function App() {
  const [page, setPage] = useState<Page>("targets");
  const [prefs, setPrefs] = useState(defaults);
  const preferences = useRef(defaults);
  const pendingSave = useRef<number | undefined>(undefined);
  const saved = useRef(Promise.resolve());
  const [saveError, setSaveError] = useState("");
  const [targets, setTargets] = useState<Target[]>([]);
  const [targetQuery, setTargetQuery] = useState("");
  const [targetScope, setTargetScope] = useState<Scope>("process");
  const [choice, setChoice] = useState<string | null>(null);
  const [target, setTarget] = useState<Target | null>(null);
  const [targetsLoading, setTargetsLoading] = useState(false);
  const [targetsError, setTargetsError] = useState("");
  const [notice, setNotice] = useState("");
  const [dialog, setDialog] = useState<Prompt | null>(null);
  const [pulse, setPulse] = useState<Pulse | null>(null);
  const session = useRef<number | null>(null);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [expanded, setExpanded] = useState(new Set<number>());
  const [selected, setSelected] = useState<number | null>(null);
  const selectedId = useRef<number | null>(null);
  const [retained, setRetained] = useState<ElementRow | null>(null);
  const [reveal, setReveal] = useState<{ id: number; request: number } | null>(null);
  const [side, setSide] = useState<"tree" | "details" | "none">("details");
  const [query, setQuery] = useState("");
  const [filters, setFilters] = useState<Filters>(filtersFor(defaults.searchField));
  const [mode, setMode] = useState(defaults.matchMode);
  const [sort, setSort] = useState(defaults.sort);
  const [ranking, setRanking] = useState<number[]>([]);
  const searchInput = useRef<HTMLInputElement>(null);
  const [reading, setReading] = useState(false);
  const [inspection, setInspection] = useState<Inspection | null>(null);
  const [inspectionError, setInspectionError] = useState("");
  const [property, setProperty] = useState("");
  const [visibility, setVisibility] = useState(new Map<number, boolean>());
  const [unavailable, setUnavailable] = useState(new Set<number>());
  const [held, setHeld] = useState<number | null>(null);
  const [visibleHighlight, setVisibleHighlight] = useState<number | null>(null);
  const highlightVersion = useRef(0);
  const [watches, setWatches] = useState(new Map<number, WatchInfo>());
  const [updates, setUpdates] = useState(new Map<number, WatchUpdate[]>());
  const [diagnostics, setDiagnostics] = useState<Diagnostic | null>(null);
  const [diagnosticsError, setDiagnosticsError] = useState("");
  const [hiddenLogThrough, setHiddenLogThrough] = useState(0);
  const [context, setContext] = useState<{ x: number; y: number } | null>(null);
  const validateVersion = useRef(0);
  const targetListVersion = useRef(0);
  const targetSwitch = useRef(0);

  const index = useMemo(() => new Map(entries.map(entry => [entry[0].id, entry])), [entries]);
  const children = useMemo(() => {
    const branches = new Map<number | null, Entry[]>();
    for (const entry of entries) {
      const parent = entry[0].parent === null || !index.has(entry[0].parent) ? null : entry[0].parent;
      const list = branches.get(parent) ?? [];
      list.push(entry); branches.set(parent, list);
    }
    return branches;
  }, [entries, index]);
  const tree = useMemo(() => flattenTree(children, expanded), [children, expanded]);
  const results = useMemo(() => arrangeRows(index, query.trim() ? ranking : entries.map(entry => entry[0].id), filters, sort, visibility, unavailable),
    [index, query, ranking, entries, filters, sort, visibility, unavailable]);
  const kinds = useMemo(() => [...new Set(entries.map(([row]) => row.control_type ?? "Unknown"))].sort(), [entries]);
  const windows = (children.get(null) ?? []).map(entry => entry[0]);
  const selectedRow = selected == null ? null : index.get(selected)?.[0] ?? retained;
  const connected = pulse != null && pulse.status.connection !== "Unavailable" && pulse.status.connection !== "Detached";
  const actionReady = connected && selected != null && !!selectedRow;
  const visibleEvents = diagnostics ? { ...diagnostics, log: diagnostics.log.filter(event => event.id > hiddenLogThrough) } : null;

  function report(error: unknown) { setNotice(String(error)); }

  function clearSessionState(next: Pulse | null) {
    session.current = next?.session ?? null;
    selectedId.current = null; validateVersion.current++;
    setPulse(next); setEntries([]); setRanking([]); setSelected(null); setRetained(null); setExpanded(new Set());
    setInspection(null); setInspectionError(""); setReading(false); setProperty(""); setReveal(null);
    setVisibility(new Map()); setUnavailable(new Set()); setWatches(new Map()); setUpdates(new Map());
    setHeld(null); setDiagnostics(null); setDiagnosticsError(""); setHiddenLogThrough(0); setContext(null);
    setVisibleHighlight(null);
    highlightVersion.current++;
    setFilters(previous => ({ ...previous, windows: [] }));
  }

  function flushPreferences() {
    window.clearTimeout(pendingSave.current);
    const amended = preferences.current;
    saved.current = saved.current.then(async () => {
      try {
        const replacement = await api.save(amended);
        if (replacement) clearSessionState(replacement);
        setSaveError("");
      } catch (error) { setSaveError(`Settings could not be saved. ${String(error)}`); }
    });
  }

  function changePrefs(patch: Partial<Preferences>) {
    const apply = () => {
      const next = { ...preferences.current, ...patch };
      preferences.current = next; setPrefs(next);
      window.clearTimeout(pendingSave.current);
      pendingSave.current = window.setTimeout(flushPreferences, 180);
    };
    if (patch.treeView && patch.treeView !== preferences.current.treeView && session.current !== null) {
      setDialog({ title: "Change tree view?", body: "The index will be rebuilt for the attached target. Active highlights and watches will end.",
        confirm: "Rebuild index", run: apply });
    } else apply();
  }

  async function reloadTargets() {
    const version = ++targetListVersion.current;
    setTargetsLoading(true); setTargetsError("");
    try {
      const items = await api.targets();
      if (version === targetListVersion.current) { setTargets(items); setChoice(null); }
    } catch (error) {
      if (version === targetListVersion.current) setTargetsError(String(error));
    } finally {
      if (version === targetListVersion.current) setTargetsLoading(false);
    }
  }

  useEffect(() => {
    void reloadTargets();
    let alive = true;
    const listeners: (() => void)[] = [];
    function keep(promise: Promise<() => void>) {
      void promise.then(stop => { if (alive) listeners.push(stop); else stop(); }).catch(report);
    }
    keep(listen<Pulse | null>("inspector-pulse", event => {
      const value = event.payload;
      if (value && value.session === session.current) {
        setPulse(previous => !previous || previous.revision <= value.revision ? value : previous);
        if (value.status.connection === "Unavailable") { setHeld(null); setVisibleHighlight(null); setWatches(new Map()); }
      }
    }));
    keep(listen<WatchEvent>("watch-change", event => {
      const { session: owner, update } = event.payload;
      if (owner !== session.current) return;
      setUpdates(old => new Map(old).set(update.element, [...(old.get(update.element) ?? []).slice(-29), update]));
      for (const change of update.changes) {
        if (change.field === "Visible" && change.current !== null) setVisibility(old => new Map(old).set(update.element, change.current === "true"));
        if (change.field === "Availability") setWatches(old => {
          const info = old.get(update.element);
          return info ? new Map(old).set(update.element, { ...info, available: change.current === "available" }) : old;
        });
      }
    }));
    const appWindow = getCurrentWindow();
    async function start() {
      const loaded = await api.preferences();
      if (!alive) return;
      const effective = loaded.restorePanels ? loaded : { ...loaded, treeWidth: defaults.treeWidth, detailsWidth: defaults.detailsWidth, showTree: true, showDetails: true };
      preferences.current = effective; setPrefs(effective);
      setMode(effective.matchMode); setFilters(filtersFor(effective.searchField)); setSort(effective.sort);
      if (effective.restoreTargetPicker) { setTargetQuery(effective.targetQuery); setTargetScope(effective.targetScope); }
      if (effective.restoreWindow && effective.geometry) {
        const { x, y, width, height } = effective.geometry;
        const bounds = await availableMonitors();
        if (bounds.some(monitor => x + 100 >= monitor.position.x && x + 100 < monitor.position.x + monitor.size.width
          && y + 40 >= monitor.position.y && y + 40 < monitor.position.y + monitor.size.height)) {
          await appWindow.setSize(new PhysicalSize(width, height));
          await appWindow.setPosition(new PhysicalPosition(x, y));
        }
      }
      let geometryTimer: number | undefined;
      function recordWindow() {
        window.clearTimeout(geometryTimer);
        geometryTimer = window.setTimeout(async () => {
          if (!alive || !preferences.current.restoreWindow || await appWindow.isMaximized()) return;
          const [position, size] = await Promise.all([appWindow.outerPosition(), appWindow.innerSize()]);
          if (size.width > 0 && size.height > 0) changePrefs({ geometry: { x: position.x, y: position.y, width: size.width, height: size.height } });
        }, 230);
      }
      keep(appWindow.onMoved(recordWindow)); keep(appWindow.onResized(recordWindow));
    }
    void start().catch(report);
    return () => { alive = false; listeners.forEach(stop => stop()); };
  }, []);

  const sessionId = pulse?.session;
  const revision = pulse?.revision;
  useEffect(() => {
    if (sessionId === undefined) return;
    let active = true;
    void api.snapshot(sessionId).then(result => {
      if (!active || session.current !== result.session) return;
      setEntries(result.rows);
      setPulse(previous => previous && previous.session === result.session && result.revision > previous.revision
        ? { session: result.session, revision: result.revision, status: result.status, last_update: result.last_update } : previous);
    }).catch(error => { if (active && session.current === sessionId) report(error); });
    return () => { active = false; };
  }, [sessionId, revision]);

  useEffect(() => {
    if (sessionId === undefined || !query.trim()) return;
    let active = true;
    const timeout = window.setTimeout(() => {
      void api.search(sessionId, query, filters.field, mode === "exact").then(response => {
        if (active && session.current === response.session) setRanking(response.ids);
      }).catch(error => { if (active && session.current === sessionId) report(error); });
    }, 55);
    return () => { active = false; window.clearTimeout(timeout); };
  }, [sessionId, revision, query, filters.field, mode]);

  useEffect(() => {
    if (page !== "diagnostics" || sessionId === undefined) return;
    let active = true;
    async function refresh() {
      try {
        const result = await api.diagnostics(sessionId!);
        if (active) { setDiagnostics(result); setDiagnosticsError(""); }
      } catch (error) { if (active) setDiagnosticsError(String(error)); }
    }
    void refresh();
    const interval = window.setInterval(refresh, 800);
    return () => { active = false; window.clearInterval(interval); };
  }, [page, sessionId]);

  useEffect(() => {
    if (page === "inspector") searchInput.current?.focus();
    else if (page !== "targets") document.querySelector<HTMLElement>(".page-header h1")?.focus();
  }, [page]);

  useEffect(() => { document.documentElement.dataset.theme = prefs.theme; }, [prefs.theme]);

  function openTargets() { setPage("targets"); setNotice(""); void reloadTargets(); }
  function showWorkspace() { setPage(session.current === null ? "targets" : "inspector"); }

  async function connect(key: string) {
    const selectedTarget = targets.find(item => item.key === key);
    if (!selectedTarget || targetsLoading) return;
    const version = ++targetSwitch.current;
    setTargetsLoading(true); setTargetsError("");
    try {
      const result = await api.attach(key);
      if (targetSwitch.current !== version) return;
      clearSessionState(result); setTarget(selectedTarget); setQuery("");
      setMode(preferences.current.matchMode); setFilters(filtersFor(preferences.current.searchField)); setSort(preferences.current.sort);
      if (preferences.current.restoreTargetPicker) changePrefs({ targetQuery, targetScope });
      setNotice(""); setPage("inspector");
    } catch (error) { if (targetSwitch.current === version) setTargetsError(String(error)); }
    finally { if (targetSwitch.current === version) setTargetsLoading(false); }
  }

  function disconnect() {
    const stop = async () => {
      ++targetSwitch.current;
      try { await api.detach(); clearSessionState(null); setTarget(null); openTargets(); }
      catch (error) { report(error); }
    };
    if (prefs.confirmDisconnect) setDialog({ title: "Disconnect target?", body: "This ends the inspection session and clears its highlights and watches.", confirm: "Disconnect", run: () => void stop() });
    else void stop();
  }

  async function operate(command: LiveAction) {
    const owner = session.current;
    if (owner === null) return null;
    try {
      const response = await api.act(owner, command);
      if (response.session !== session.current) return null;
      return response.result;
    } catch (error) { if (session.current === owner) report(error); return null; }
  }

  async function inspectRow(id: number, details = true) {
    if (session.current === null || !connected) return;
    const owner = session.current;
    const version = ++validateVersion.current;
    setReading(true); setInspectionError("");
    try {
      const response = await api.act(owner, { kind: "inspect", id, details });
      if (version !== validateVersion.current || response.session !== session.current || selectedId.current !== id) return;
      if (response.result?.kind === "inspection") {
        setInspection(response.result.data);
        setUnavailable(old => { const next = new Set(old); next.delete(id); return next; });
        const offscreen = response.result.data.properties.find(([name]) => name === "IsOffscreen")?.[1];
        if (offscreen === "true" || offscreen === "false") setVisibility(old => new Map(old).set(id, offscreen === "false"));
      }
    } catch (error) {
      if (version === validateVersion.current && owner === session.current && selectedId.current === id) {
        setInspectionError(String(error)); setUnavailable(old => new Set(old).add(id));
      }
    } finally { if (version === validateVersion.current && owner === session.current) setReading(false); }
  }

  function chooseRow(id: number) {
    if (selectedId.current === id) return;
    selectedId.current = id; setSelected(id); setRetained(index.get(id)?.[0] ?? null);
    setInspection(null); setInspectionError(""); setProperty("");
    const sessionAtSelection = session.current;
    void inspectRow(id).then(() => {
      if (session.current === sessionAtSelection && selectedId.current === id && preferences.current.autoHighlight && held === null) {
        void operate({ kind: "highlight", id, hold: false });
      }
    });
  }

  function rowState(entry: Entry): string | undefined {
    return unavailable.has(entry[0].id) || pulse?.status.connection === "Unavailable" ? "Unavailable"
      : entry[1] === "Stale" ? "Possibly stale" : undefined;
  }

  function rowContext(row: ElementRow): string {
    const parent = row.parent === null ? undefined : index.get(row.parent)?.[0];
    const window = row.window === row.id || row.window === row.parent ? undefined : index.get(row.window)?.[0];
    return [parent && (parent.name || parent.automation_id || parent.control_type), window && (window.name || window.control_type)].filter(Boolean).join(" · ");
  }

  function toggleBranch(id: number) {
    const wasOpen = expanded.has(id);
    setExpanded(previous => { const next = new Set(previous); if (next.has(id)) next.delete(id); else next.add(id); return next; });
    if (!wasOpen && pulse?.status.partial && !children.get(id)?.length) void operate({ kind: "refresh", id });
  }

  function revealSelected() {
    const id = selectedId.current;
    if (id == null || !index.has(id)) { report("This element is currently unavailable in the indexed tree."); return; }
    const parents = new Set<number>();
    let row = index.get(id)?.[0];
    while (row?.parent != null && !parents.has(row.parent)) { parents.add(row.parent); row = index.get(row.parent)?.[0]; }
    setExpanded(previous => new Set([...previous, ...parents])); setSide("tree");
    if (!prefs.showTree) changePrefs({ showTree: true });
    setReveal(previous => ({ id, request: (previous?.request ?? 0) + 1 }));
  }

  async function highlight(id: number, hold: boolean) {
    const version = ++highlightVersion.current;
    const reply = await operate({ kind: "highlight", id, hold });
    if (version !== highlightVersion.current || reply?.kind !== "highlighted") return;
    setHeld(hold ? id : null);
    setVisibleHighlight(hold || reply.data.shown.length ? id : null);
    if (!hold) window.setTimeout(() => { if (version === highlightVersion.current) setVisibleHighlight(null); }, reply.data.visible_for.secs * 1000);
    if (reply.data.skipped.length) report(reply.data.skipped.map(([, reason]) => reason).join(" "));
  }

  function clearHighlight() {
    highlightVersion.current++;
    setHeld(null); setVisibleHighlight(null); void operate({ kind: "clearHighlight" });
  }

  async function watch(fields = "") {
    const id = selectedId.current;
    if (id === null) return;
    const result = await operate({ kind: "watch", id, fields: fields.split(",").map(value => value.trim()).filter(Boolean) });
    if (result?.kind !== "watching") return;
    setWatches(old => new Map(old).set(id, result.data));
    setUpdates(old => { const next = new Map(old); next.delete(id); return next; });
  }

  async function unwatchSelected() {
    const id = selectedId.current;
    if (id === null) return;
    const result = await operate({ kind: "unwatch", id });
    if (result?.kind !== "unwatched") return;
    setWatches(old => { const next = new Map(old); next.delete(id); return next; });
  }

  function copy(text?: string | null) {
    if (text) void writeText(text).catch(report);
  }
  const actions: Actions = {
    choose: { label: "Choose Target…", key: "Ctrl+O", run: openTargets },
    disconnect: { label: "Disconnect Target", disabled: sessionId === undefined, run: disconnect },
    settings: { label: "Settings…", key: "Ctrl+,", run: () => setPage("settings") },
    exit: { label: "Exit", key: "Alt+F4", run: () => { flushPreferences(); void saved.current.then(() => getCurrentWindow().close()).catch(report); } },
    copy: { label: "Copy", key: "Ctrl+C", run: () => copy(window.getSelection()?.toString() || (selectedRow ? label(selectedRow) : undefined)) },
    copyName: { label: "Copy Name", disabled: !selectedRow?.name, run: () => copy(selectedRow?.name) },
    copyAid: { label: "Copy AutomationId", disabled: !selectedRow?.automation_id, run: () => copy(selectedRow?.automation_id) },
    copyProperty: { label: "Copy Property Value", disabled: !property, run: () => copy(property) },
    selectAll: { label: "Select All", key: "Ctrl+A", run: () => { const field = document.activeElement; if (field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement) field.select(); } },
    focus: { label: "Focus Search", key: "Ctrl+F", disabled: !target, run: () => { setPage("inspector"); requestAnimationFrame(() => searchInput.current?.focus()); } },
    tree: { label: "Show Tree Panel", checked: prefs.showTree, run: () => { setSide(side === "tree" ? "none" : "tree"); if (window.innerWidth >= 1080) changePrefs({ showTree: !prefs.showTree }); else if (!prefs.showTree) changePrefs({ showTree: true }); } },
    details: { label: "Show Details Panel", checked: prefs.showDetails, run: () => { setSide(side === "details" ? "none" : "details"); if (window.innerWidth >= 1080) changePrefs({ showDetails: !prefs.showDetails }); else if (!prefs.showDetails) changePrefs({ showDetails: true }); } },
    resetLayout: { label: "Reset Panel Layout", run: () => { changePrefs({ treeWidth: 260, detailsWidth: 380, showTree: true, showDetails: true }); setSide("details"); } },
    diagnostics: { label: "Diagnostics", run: () => setPage("diagnostics") },
    reloadTargets: { label: "Refresh Target List", run: () => { setPage("targets"); void reloadTargets(); } },
    refresh: { label: "Refresh Current Scope", key: "F5", disabled: !connected, run: () => void operate({ kind: "refresh" }) },
    branch: { label: "Refresh Selected Branch", disabled: !actionReady, run: () => { if (selectedId.current != null) void operate({ kind: "refresh", id: selectedId.current }); } },
    pause: { label: prefs.background ? "Pause Background Discovery" : "Resume Background Discovery", checked: !prefs.background, run: () => changePrefs({ background: !prefs.background }) },
    highlight: { label: "Highlight Selected Item", key: "Ctrl+H", disabled: !actionReady,
      checked: selected !== null && selected === visibleHighlight,
      run: () => { if (selectedId.current != null) selectedId.current === visibleHighlight ? clearHighlight() : void highlight(selectedId.current, false); } },
    hold: { label: held === selected && held !== null ? "Clear held highlight" : "Hold Highlight", checked: held !== null && held === selected, disabled: !actionReady,
      run: () => { if (selectedId.current != null) held === selectedId.current ? clearHighlight() : void highlight(selectedId.current, true); } },
    clearHighlight: { label: "Clear Highlight", disabled: !connected, run: clearHighlight },
    inspect: { label: "Refresh Selected Item", disabled: !actionReady, run: () => { if (selectedId.current != null) void inspectRow(selectedId.current); } },
    reveal: { label: "Reveal in Tree", disabled: selected == null, run: revealSelected },
    watch: { label: "Watch Selected Item", disabled: !actionReady, run: () => void watch() },
    unwatch: { label: "Stop Watch", disabled: selected == null || !watches.has(selected), run: () => void unwatchSelected() },
    shortcuts: { label: "Keyboard Shortcuts", run: () => setDialog({ title: "Keyboard shortcuts", body: "Ctrl+O Choose target · Ctrl+F Search · Ctrl+H Highlight · F5 Refresh · Ctrl+, Settings. Use the arrow keys to navigate results and expand tree branches." }) },
    about: { label: "About", run: () => setDialog({ title: "UIA Inspector", body: "Version 0.1.0. Search and inspect the Windows UI Automation tree of a running application." }) },
  };
  const actionsRef = useRef(actions);
  actionsRef.current = actions;

  useEffect(() => {
    function keys(event: KeyboardEvent) {
      if (event.defaultPrevented || event.altKey || event.metaKey || document.querySelector("dialog[open]")) return;
      const key = event.key.toLowerCase();
      const editable = event.target instanceof HTMLElement && (event.target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(event.target.tagName));
      const action = event.ctrlKey ? ({ o: "choose", f: "focus", h: "highlight", ",": "settings", c: "copy" } as Record<string, string>)[key]
        : key === "f5" ? "refresh" : undefined;
      if (action && !(editable && action === "copy")) {
        event.preventDefault();
        const entry = actionsRef.current[action];
        if (!entry.disabled) entry.run();
      }
      if (key === "escape") {
        setContext(null);
        const filters = document.querySelector<HTMLDetailsElement>(".filters[open]");
        if (filters) { filters.open = false; filters.querySelector("summary")?.focus(); }
      }
    }
    window.addEventListener("keydown", keys);
    return () => window.removeEventListener("keydown", keys);
  }, []);

  function showContext(x: number, y: number) {
    setContext({ x: Math.min(x, window.innerWidth - 205), y: Math.min(y, window.innerHeight - 230) });
  }
  function split(side: "tree" | "details", event: ReactPointerEvent<HTMLDivElement>) {
    const node = event.currentTarget;
    const key = side === "tree" ? "treeWidth" : "detailsWidth";
    const origin = event.clientX;
    const start = prefs[key];
    node.setPointerCapture(event.pointerId);
    function move(next: PointerEvent) {
      const width = Math.min(540, Math.max(180, start + (next.clientX - origin) * (side === "tree" ? 1 : -1)));
      changePrefs({ [key]: width });
    }
    node.addEventListener("pointermove", move);
    node.addEventListener("lostpointercapture", () => node.removeEventListener("pointermove", move), { once: true });
  }

  const state = pulse?.status;
  const selectedState = selected !== null && (!index.has(selected) || unavailable.has(selected) || state?.connection === "Unavailable")
    ? "Unavailable" : selected !== null && index.get(selected)?.[1] === "Stale" ? "Possibly stale" : undefined;
  const statusText = state?.paused ? "Paused" : state?.connection === "Unavailable" ? "Target unavailable" : state?.connection ?? "No target";
  return <div className="app" data-theme={prefs.theme} data-motion={prefs.reduceMotion ? "reduced" : "system"}
    style={{ "--text-scale": prefs.textScale / 100 } as CSSProperties}>
    <Menubar actions={actions}/>
    {notice && <div className="notice" role="status"><span>{notice}</span><button aria-label="Dismiss" onClick={() => setNotice("")}>×</button></div>}
    {page === "targets" && <TargetPicker targets={targets} query={targetQuery} onQuery={setTargetQuery}
      choice={choice} onChoice={setChoice} selectedScope={targetScope} onScope={setTargetScope}
      loading={targetsLoading} error={targetsError} refresh={() => void reloadTargets()} connect={key => void connect(key)}
      cancel={target ? showWorkspace : undefined}/>}
    {page === "settings" && <SettingsPage value={prefs} change={changePrefs} close={showWorkspace} saveError={saveError} retry={flushPreferences}
      reset={() => setDialog({ title: "Restore default settings?", body: "This restores the default appearance, layout, and inspection settings.", confirm: "Restore defaults", run: () => changePrefs(defaults) })}/>}
    {page === "diagnostics" && <DiagnosticsPage data={visibleEvents} status={state ?? null} target={target} treeView={prefs.treeView}
      close={showWorkspace} error={diagnosticsError}
      clear={() => setHiddenLogThrough(diagnostics?.log.at(-1)?.id ?? 0)}
      copy={() => setDialog({ title: "Copy diagnostics?", body: "This includes the target name, process ID, and provider messages.", confirm: "Copy", run: () => copy(JSON.stringify({ target, status: state, diagnostics: visibleEvents }, null, 2)) })}/>}
    {page === "inspector" && <main className="inspector">
      <header className="search-bar">
        <button className="target-switch" onClick={actions.choose.run} title={target?.name}><span className="app-glyph" aria-hidden>▣</span>
          <span><strong className="truncate">{target?.name ?? "Choose target"}</strong><small>{target?.scope === "process" ? "All windows" : "Selected window"}</small></span><span aria-hidden>⌄</span>
        </button>
        <label className="search-field"><span aria-hidden>⌕</span><input ref={searchInput} aria-label="Search Name or AutomationId"
          placeholder="Search exposed elements…" value={query} onChange={event => setQuery(event.target.value)}/>
          {query ? <button type="button" aria-label="Clear search" className="icon-button" onClick={() => { setQuery(""); searchInput.current?.focus(); }}>×</button> : <kbd>Ctrl+F</kbd>}
        </label>
        <select aria-label="Match mode" value={mode} onChange={event => setMode(event.target.value as Preferences["matchMode"])}>
          <option value="fuzzy">Fuzzy</option><option value="exact">Exact</option>
        </select>
        <FiltersPopover filters={filters} change={setFilters} kinds={kinds} windows={windows} reset={() => setFilters(filtersFor("both"))}/>
        <ActionButton action={actions.refresh} className="icon-button">↻</ActionButton>
      </header>
      <div className="info-strip"><span>{state?.indexed ?? 0} indexed</span>
        {state?.partial && <span className="warning">Partial index · more results may appear</span>}
        {state?.error && <span className="error truncate" title={state.error}>{state.error}</span>}
        {state?.paused && <span className="warning">Background discovery paused</span>}
        <div className="narrow-controls"><ActionButton action={actions.tree}>Tree</ActionButton><ActionButton action={actions.details}>Details</ActionButton></div>
      </div>
      <div className="workspace" data-side={side} style={{ "--tree-width": `${prefs.treeWidth}px`, "--details-width": `${prefs.detailsWidth}px` } as CSSProperties}>
        {prefs.showTree && <section className="panel tree-panel" aria-labelledby="tree-title">
          <header className="panel-header"><h2 id="tree-title">Tree</h2><div className="tools"><ActionButton action={actions.branch} className="icon-button">↻</ActionButton><ElementPanelMenu actions={actions}/></div></header>
          {tree.length ? <VirtualRows tree rows={tree} estimate={30} name="Tree" selected={selected} reveal={reveal}
            identify={row => row.entry[0].id} choose={chooseRow} onTreeKey={(key, row) => {
              if (key === "ArrowRight" && !row.expanded && row.hasChildren) toggleBranch(row.entry[0].id);
              else if (key === "ArrowLeft" && row.expanded) toggleBranch(row.entry[0].id);
              else if (key === "ArrowLeft" && row.entry[0].parent != null) chooseRow(row.entry[0].parent);
              else if (key === "ArrowRight" && row.expanded) {
                const first = children.get(row.entry[0].id)?.[0];
                if (first) chooseRow(first[0].id);
              }
            }}
            render={row => <TreeItem row={row} selected={selected === row.entry[0].id} select={() => chooseRow(row.entry[0].id)}
              toggle={() => toggleBranch(row.entry[0].id)} onContext={showContext} state={rowState(row.entry)}/>}/>
            : <div className="empty">{state?.partial ? "Discovering target windows…" : "No indexed windows."}</div>}
        </section>}
        {prefs.showTree && <div className="splitter tree-split" role="separator" aria-label="Tree width" aria-orientation="vertical" tabIndex={0}
          onPointerDown={event => split("tree", event)} onKeyDown={event => { if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
            event.preventDefault(); changePrefs({ treeWidth: Math.min(520, Math.max(180, prefs.treeWidth + (event.key === "ArrowLeft" ? -12 : 12))) });
          } }}/>}
        <section className="panel results-panel" aria-labelledby="results-title">
          <header className="panel-header"><h2 id="results-title">Results <span className="quiet">{results.length} {state?.partial ? "indexed" : ""}</span></h2>
            <select aria-label="Sort results" value={sort} onChange={event => setSort(event.target.value as Preferences["sort"])}>
              {sortOptions.map(([value, title]) => <option key={value} value={value}>{title}</option>)}
            </select></header>
          {results.length ? <VirtualRows rows={results} estimate={prefs.fullIds ? 70 : 56} name="Results" selected={selected}
            identify={entry => entry[0].id} choose={chooseRow} activate={() => actions.highlight.run()} render={entry => {
              const row = entry[0];
              return <ResultItem row={row} selected={selected === row.id} select={() => chooseRow(row.id)} open={showContext}
                highlight={() => { chooseRow(row.id); actions.highlight.run(); }} context={rowContext(row)} state={rowState(entry)} fullIds={prefs.fullIds}/>;
            }}/> : <div className="empty results-empty"><strong>{query || filters.types.length || filters.windows.length ? "No indexed matches" : "Waiting for indexed elements"}</strong>
              <span>{state?.partial ? "More results may appear as discovery continues." : "Try another search or clear the filters."}</span></div>}
        </section>
        {prefs.showDetails && <div className="splitter details-split" role="separator" aria-label="Details width" aria-orientation="vertical" tabIndex={0}
          onPointerDown={event => split("details", event)} onKeyDown={event => { if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
            event.preventDefault(); changePrefs({ detailsWidth: Math.min(540, Math.max(240, prefs.detailsWidth + (event.key === "ArrowLeft" ? 12 : -12))) });
          } }}/>}
        {prefs.showDetails && <DetailPanel row={selectedRow} context={selectedRow ? rowContext(selectedRow) : ""} state={selectedState}
          details={inspection} error={inspectionError} loading={reading} actions={actions} selectedProperty={property} setProperty={setProperty}
          watch={selected !== null ? watches.get(selected) : undefined} updates={selected !== null ? updates.get(selected) ?? [] : []}
          startWatch={fields => void watch(fields)} refreshPatterns={actions.inspect.run}/>}
      </div>
    </main>}
    <footer className="status-bar"><button className="state-button" onClick={actions.diagnostics.run}><span aria-live="polite"><Badge state={statusText}/></span></button>
      {target && <span className="truncate" title={target.name}>{target.name} · PID {target.pid}</span>}
      {state?.event_warning && <span className="warning">Event subscription issue</span>}
      <span className="footer-spacer"/>{watches.size > 0 && <span aria-label="Active watches">{watches.size} {watches.size === 1 ? "watch" : "watches"}</span>}
      {state && <span>{state.pending} pending</span>}
      {pulse?.last_update && <span title="Last successful index update">Updated {timestamp(pulse.last_update)}</span>}
    </footer>
    {context && <div className="context-scrim" onPointerDown={() => setContext(null)}><div className="context-menu menu-content"
      style={{ left: context.x, top: context.y }} onPointerDown={event => event.stopPropagation()} role="menu" aria-label="Element actions">
      {["highlight", "hold", "reveal", "inspect", "branch", "watch", "copyName", "copyAid"].map((name, index) =>
        <button className="menu-item" role="menuitem" autoFocus={index === 0} key={name} disabled={actions[name].disabled}
          onClick={() => { setContext(null); actions[name].run(); }}>{actions[name].label}</button>)}
    </div></div>}
    {dialog && <Dialog value={dialog} close={() => setDialog(null)}/>}
  </div>;
}

createRoot(document.getElementById("root")!).render(<App/>);

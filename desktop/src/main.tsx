import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from "react";
import { createRoot } from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import { availableMonitors, getCurrentWindow, PhysicalPosition, PhysicalSize } from "@tauri-apps/api/window";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { api, arrangeRows, defaults, elementPath, filtersFor, findPath, flattenTree, label, timestamp,
  type Diagnostic, type ElementRow, type Entry, type Filters, type LiveAction, type PathStep,
  type PickerEvent, type PickerMode, type Preferences, type Pulse, type Reattached, type RecentTarget, type Scope, type SearchOptions, type Target } from "./model";
import { ActionButton, Badge, DetailPanel, DiagnosticsPage, ElementPanelMenu, FiltersPopover, FreshnessMark, Menubar,
  SettingsPage, TargetPicker, TargetSwitcher, HighlightsMenu, TreeItem, VirtualRows, sortOptions, type Actions } from "./views";
import { Icon } from "./icons";
import { useLiveDetails } from "./live-details";
import { treeIndent, treeMinWidth } from "./tree-layout";
import "./styles.css";

type Page = "targets" | "inspector" | "settings" | "diagnostics";
type IndexedSearch = { text: string; options: SearchOptions };
type Prompt = { title: string; body: string; confirm?: string; run?: () => void };
/** Elements to find again after reattaching to a reopened target. */
type Restore = { selected: PathStep[] | null; checked: PathStep[][]; started: number };
const RESTORE_TIMEOUT = 60_000;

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
  const [recent, setRecent] = useState<RecentTarget[]>([]);
  const [targetQuery, setTargetQuery] = useState("");
  const [targetScope, setTargetScope] = useState<Scope>("process");
  const [choice, setChoice] = useState<string | null>(null);
  const [target, setTarget] = useState<Target | null>(null);
  const [targetsLoading, setTargetsLoading] = useState(false);
  const [attaching, setAttaching] = useState(false);
  const attachPending = useRef(false);
  const [windowPicking, setWindowPicking] = useState(false);
  const [pickedElement, setPickedElement] = useState<Extract<PickerEvent, { kind: "element" }> | null>(null);
  const pickerConfig = useRef(Promise.resolve());
  const acceptTargetRef = useRef(acceptTarget);
  acceptTargetRef.current = acceptTarget;
  const reattachRef = useRef(reattach);
  reattachRef.current = reattach;
  const restore = useRef<Restore | null>(null);
  const [targetsError, setTargetsError] = useState("");
  const [notice, setNotice] = useState("");
  const [info, setInfo] = useState("");
  const [dialog, setDialog] = useState<Prompt | null>(null);
  const [pulse, setPulse] = useState<Pulse | null>(null);
  const session = useRef<number | null>(null);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [expanded, setExpanded] = useState(new Set<number>());
  const treeHorizontal = useRef(0);
  const treeScroll = useRef({ tree: 0, search: 0 });
  const [selected, setSelected] = useState<number | null>(null);
  const selectedId = useRef<number | null>(null);
  const [retained, setRetained] = useState<ElementRow | null>(null);
  const [reveal, setReveal] = useState<{ id: number; request: number } | null>(null);
  const [query, setQuery] = useState("");
  const [filters, setFilters] = useState<Filters>(filtersFor(defaults.searchField));
  const [mode, setMode] = useState(defaults.matchMode);
  const [sort, setSort] = useState(defaults.sort);
  const [ranking, setRanking] = useState<{ search: IndexedSearch; ids: number[] } | null>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const [property, setProperty] = useState("");
  const [unavailable, setUnavailable] = useState(new Set<number>());
  const [checked, setChecked] = useState(new Map<number, ElementRow>());
  const checkedRef = useRef(new Map<number, ElementRow>());
  const hoverId = useRef<number | null>(null);
  const highlightRevision = useRef(0);
  const highlightFrame = useRef(0);
  const highlightEnabled = useRef(false);
  const [highlightStatus, setHighlightStatus] = useState<Record<string, string>>({});
  const [diagnostics, setDiagnostics] = useState<Diagnostic | null>(null);
  const [diagnosticsError, setDiagnosticsError] = useState("");
  const [hiddenLogThrough, setHiddenLogThrough] = useState(0);
  const [context, setContext] = useState<{ x: number; y: number } | null>(null);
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
  const { field, types, windows: windowFilters, freshness, visibility } = filters;
  const searchUnavailable = freshness === "all" ? null : unavailable;
  const indexedSearch = useMemo<IndexedSearch | null>(() => {
    const text = query.trim();
    if (!text && !types.length && !windowFilters.length && freshness === "all" && visibility === "all") return null;
    return { text, options: { field, types, windows: windowFilters,
      freshness: freshness === "all" ? null : freshness, exact: mode === "exact",
      visibility: visibility === "all" ? null : visibility,
      order: sort,
      unavailable: searchUnavailable ? [...searchUnavailable] : [] } };
  }, [query, field, types, windowFilters, freshness, visibility, mode, sort, searchUnavailable]);
  const searching = indexedSearch !== null;
  const results = useMemo(() => indexedSearch && ranking?.search === indexedSearch
    ? arrangeRows(index, ranking.ids) : [], [index, indexedSearch, ranking]);
  const kinds = useMemo(() => [...new Set(entries.map(([row]) => row.control_type ?? "Unknown"))].sort(), [entries]);
  const windows = (children.get(null) ?? []).map(entry => entry[0]);
  const selectedRow = selected == null ? null : index.get(selected)?.[0] ?? retained;
  const connected = pulse != null && !["Waiting", "Unavailable", "Detached"].includes(pulse.status.connection);
  highlightEnabled.current = connected;
  const actionReady = connected && selected != null && !!selectedRow;
  const visibleEvents = diagnostics ? { ...diagnostics, log: diagnostics.log.filter(event => event.id > hiddenLogThrough) } : null;
  const resultRows = useMemo(() => results.map(entry => ({ entry, depth: 0, expanded: false, hasChildren: false })), [results]);

  const report = useCallback((error: unknown) => setNotice(String(error)), []);
  const reportLiveState = useCallback((id: number, available: boolean) => {
    setUnavailable(previous => {
      if (previous.has(id) === !available) return previous;
      const next = new Set(previous);
      if (available) next.delete(id); else next.add(id);
      return next;
    });
  }, []);
  const { details: liveDetails, refresh: refreshDetails } = useLiveDetails(pulse?.session, selected,
    page === "inspector" && connected && prefs.showDetails, reportLiveState, report);
  const minTreeWidth = useMemo(() => treeMinWidth(tree), [tree]);
  const sendHighlights = useCallback(() => {
    if (highlightFrame.current) return;
    highlightFrame.current = requestAnimationFrame(() => {
      highlightFrame.current = 0;
      const owner = session.current;
      if (owner === null || !highlightEnabled.current) return;
      const highlights = [...checkedRef.current.keys()];
      const active = selectedId.current;
      if (preferences.current.highlightSelection && active !== null && !checkedRef.current.has(active)) highlights.push(active);
      void api.highlights(owner, ++highlightRevision.current, highlights, hoverId.current)
        .catch(error => { if (owner === session.current) report(error); });
    });
  }, [report]);

  const hover = useCallback((id: number | null) => {
    if (hoverId.current === id) return;
    hoverId.current = id;
    sendHighlights();
  }, [sendHighlights]);

  useEffect(() => { if (connected) sendHighlights(); }, [connected, pulse?.session, selected, prefs.highlightSelection, sendHighlights]);
  useEffect(() => { hover(null); }, [page, hover]);
  useEffect(() => {
    const blur = () => hover(null);
    window.addEventListener("blur", blur);
    return () => { window.removeEventListener("blur", blur); cancelAnimationFrame(highlightFrame.current); };
  }, [hover]);

  function clearSessionState(next: Pulse | null) {
    session.current = next?.session ?? null;
    selectedId.current = null;
    treeHorizontal.current = 0; treeScroll.current = { tree: 0, search: 0 };
    checkedRef.current = new Map(); hoverId.current = null;
    setPulse(next); setEntries([]); setRanking(null); setSelected(null); setRetained(null); setExpanded(new Set());
    setProperty(""); setReveal(null);
    setPickedElement(null);
    setUnavailable(new Set());
    setChecked(new Map()); setHighlightStatus({});
    setDiagnostics(null); setDiagnosticsError(""); setHiddenLogThrough(0); setContext(null);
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
      setDialog({ title: "Change tree view?", body: "Rebuilding the index clears the selected element and checked highlights.",
        confirm: "Rebuild index", run: apply });
    } else apply();
  }

  async function reloadTargets() {
    const version = ++targetListVersion.current;
    setTargetsLoading(true); setTargetsError("");
    void api.recentTargets().then(items => { if (version === targetListVersion.current) setRecent(items); }).catch(() => setRecent([]));
    try {
      const items = await api.targets();
      if (version === targetListVersion.current) {
        const previous = targets.find(item => item.key === choice);
        setTargets(items);
        setChoice(previous ? items.find(item => item.pid === previous.pid && item.scope === previous.scope && item.name === previous.name)?.key ?? null : null);
      }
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
      }
    }));
    keep(listen<Reattached>("target-reattached", ({ payload }) => {
      if (payload.previous === session.current) reattachRef.current(payload);
    }));
    keep(listen<[number, Record<string, string>] | null>("highlight-status", event => {
      if (event.payload?.[0] === session.current) setHighlightStatus(event.payload[1]);
    }));
    keep(listen<PickerEvent>("picker-result", ({ payload }) => {
      switch (payload.kind) {
        case "window":
          if (session.current === null || payload.pulse.session > session.current) {
            acceptTargetRef.current(payload.target, payload.pulse);
          }
          break;
        case "windowError":
          setWindowPicking(false);
          report(payload.message);
          break;
        case "cancelled":
          setWindowPicking(false);
          break;
        case "element":
          if (payload.session === session.current) setPickedElement(payload);
          break;
        case "elementError":
          if (payload.session === session.current) report(payload.message);
          break;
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
      if (effective.reopenLastTarget && session.current === null) {
        try {
          const result = await api.attachRecent(0);
          if (alive && session.current === null) acceptTargetRef.current(result.target, result.pulse);
        } catch (error) { if (alive) setNotice(`The last target was not reopened. ${String(error)}`); }
      }
    }
    void start().catch(report);
    return () => { alive = false; listeners.forEach(stop => stop()); };
  }, []);

  const sessionId = pulse?.session;
  const revision = pulse?.revision;
  const canPick = (page === "targets" || page === "inspector") && !dialog && !attaching;
  const pickerMode: PickerMode = !canPick ? "off" : windowPicking ? "windows"
    : page === "inspector" && connected && prefs.elementPicking ? "elements" : "off";
  useEffect(() => {
    if (!canPick) setWindowPicking(false);
  }, [canPick]);
  useEffect(() => {
    let current = true;
    pickerConfig.current = pickerConfig.current.then(async () => {
      if (!current) return;
      try { await api.configurePicker(pickerMode, sessionId); }
      catch (error) {
        if (current) {
          setWindowPicking(false);
          report(error);
        }
      }
    });
    return () => { current = false; };
  }, [pickerMode, sessionId, report]);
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
    if (sessionId === undefined || !indexedSearch) return;
    let active = true;
    const timeout = window.setTimeout(() => {
      void api.search(sessionId, indexedSearch.text, indexedSearch.options).then(response => {
        if (active && session.current === response.session) setRanking({ search: indexedSearch, ids: response.ids });
      }).catch(error => { if (active && session.current === sessionId) report(error); });
    }, 55);
    return () => { active = false; window.clearTimeout(timeout); };
  }, [sessionId, revision, indexedSearch, report]);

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

  function openTargets() { setWindowPicking(false); setPage("targets"); setNotice(""); void reloadTargets(); }
  function showWorkspace() { setWindowPicking(false); setPage(session.current === null ? "targets" : "inspector"); }

  function acceptTarget(selectedTarget: Target, result: Pulse) {
    clearSessionState(result); setTarget(selectedTarget); setQuery("");
    setMode(preferences.current.matchMode); setFilters(filtersFor(preferences.current.searchField)); setSort(preferences.current.sort);
    if (preferences.current.restoreTargetPicker) changePrefs({ targetQuery, targetScope });
    setWindowPicking(false); setNotice(""); setPage("inspector");
  }

  /** Switches to the session the backend started after the target reopened, keeping the page, search, and elements in view. */
  function reattach({ pulse: next, target: reopened }: Reattached) {
    const selectedPath = selectedId.current === null ? null : elementPath(index, children, selectedId.current);
    const checkedPaths = [...checkedRef.current.keys()].map(id => elementPath(index, children, id))
      .filter((path): path is PathStep[] => path !== null);
    const highlights = checkedRef.current.size;
    clearSessionState(next); setTarget(reopened);
    restore.current = selectedPath || checkedPaths.length
      ? { selected: selectedPath, checked: checkedPaths, started: Date.now() } : null;
    void reloadTargets();
    setInfo(`${reopened.name} reopened. Reattached to PID ${reopened.pid}.${highlights ? " Restoring checked highlights as they are found." : ""}`);
  }

  useEffect(() => {
    if (!info) return;
    const timeout = window.setTimeout(() => setInfo(""), 6000);
    return () => window.clearTimeout(timeout);
  }, [info]);

  async function openRecent(item: RecentTarget) {
    if (targetsLoading || attachPending.current) return;
    const version = ++targetSwitch.current;
    attachPending.current = true; setAttaching(true); setTargetsError("");
    try {
      const result = await api.attachRecent(item.index);
      if (targetSwitch.current === version) acceptTarget(result.target, result.pulse);
    } catch (error) {
      if (targetSwitch.current === version) { setTargetsError(String(error)); void reloadTargets(); }
    } finally { attachPending.current = false; setAttaching(false); }
  }

  function forgetRecent(item: RecentTarget) {
    void api.forgetRecent(item.index).then(() => api.recentTargets()).then(setRecent).catch(report);
  }

  async function connect(key: string): Promise<boolean> {
    const selectedTarget = targets.find(item => item.key === key);
    if (!selectedTarget || targetsLoading || attachPending.current) return false;
    if (connected && selectedTarget.scope === "process" && target?.scope === "process" && selectedTarget.pid === target.pid) return true;
    const version = ++targetSwitch.current;
    attachPending.current = true; setAttaching(true); setTargetsError("");
    try {
      const result = await api.attach(key);
      if (targetSwitch.current !== version) return false;
      acceptTarget(selectedTarget, result);
      return true;
    } catch (error) {
      if (targetSwitch.current === version) setTargetsError(String(error));
      return false;
    } finally { attachPending.current = false; setAttaching(false); }
  }

  function disconnect() {
    const stop = async () => {
      ++targetSwitch.current;
      try { await api.detach(); clearSessionState(null); setTarget(null); openTargets(); }
      catch (error) { report(error); }
    };
    if (prefs.confirmDisconnect) setDialog({ title: "Disconnect target?", body: "This ends the inspection session and clears checked highlights.", confirm: "Disconnect", run: () => void stop() });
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

  function chooseRow(id: number) {
    if (!prefs.showDetails) changePrefs({ showDetails: true });
    if (selectedId.current === id) return;
    selectedId.current = id; setSelected(id); setRetained(index.get(id)?.[0] ?? null);
    setProperty("");
  }

  function rowState(entry: Entry): string | undefined {
    return unavailable.has(entry[0].id) || (pulse != null && !connected) ? "Unavailable"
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

  function revealElement(id: number | null, keepSearch = false) {
    if (id == null || !index.has(id)) { report("This element is currently unavailable in the indexed tree."); return; }
    const parents = new Set<number>();
    let row = index.get(id)?.[0];
    while (row?.parent != null && !parents.has(row.parent)) { parents.add(row.parent); row = index.get(row.parent)?.[0]; }
    setExpanded(previous => new Set([...previous, ...parents]));
    if (!keepSearch) clearSearch();
    chooseRow(id);
    setReveal(previous => ({ id, request: (previous?.request ?? 0) + 1 }));
  }

  useEffect(() => {
    const pending = restore.current;
    if (!pending || sessionId === undefined || !connected) return;
    if (pending.selected) {
      const id = findPath(children, pending.selected);
      if (id !== null) {
        pending.selected = null;
        if (selectedId.current === null) revealElement(id, true);
      }
    }
    const found = new Map(checkedRef.current);
    pending.checked = pending.checked.filter(path => {
      const id = findPath(children, path);
      const row = id === null ? undefined : index.get(id)?.[0];
      if (row) found.set(row.id, row);
      return !row;
    });
    if (found.size !== checkedRef.current.size) { checkedRef.current = found; setChecked(found); sendHighlights(); }
    const settled = pulse?.status.partial === false && Date.now() - pending.started > 2000;
    if ((!pending.selected && !pending.checked.length) || settled || Date.now() - pending.started > RESTORE_TIMEOUT) restore.current = null;
  }, [children, sessionId, connected, pulse?.status.partial]);

  useEffect(() => {
    if (!pickedElement) return;
    if (pickedElement.session !== sessionId || pickerMode !== "elements") {
      setPickedElement(null);
    } else if (index.has(pickedElement.id)) {
      setPickedElement(null);
      setNotice("");
      revealElement(pickedElement.id);
    }
  }, [pickedElement, pickerMode, sessionId, index]);

  useEffect(() => {
    if (!pickedElement) return;
    const timeout = window.setTimeout(() => {
      setPickedElement(null);
      report("The picked element is no longer available in the tree.");
    }, 2000);
    return () => window.clearTimeout(timeout);
  }, [pickedElement, report]);

  function clearSearch() {
    setQuery(""); setMode("fuzzy"); setFilters(filtersFor("both"));
  }

  function toggleHighlight(id: number) {
    const row = index.get(id)?.[0] ?? checkedRef.current.get(id);
    if (!row) return;
    const next = new Map(checkedRef.current);
    if (next.has(id)) next.delete(id); else if (connected) next.set(id, row);
    checkedRef.current = next; setChecked(next); sendHighlights();
  }

  function clearHighlight() {
    checkedRef.current = new Map(); setChecked(checkedRef.current);
    sendHighlights();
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
    details: { label: prefs.showDetails ? "Hide Details" : "Show Details", checked: prefs.showDetails, run: () => changePrefs({ showDetails: !prefs.showDetails }) },
    resetLayout: { label: "Reset Panel Layout", run: () => changePrefs({ detailsWidth: defaults.detailsWidth, showDetails: true }) },
    diagnostics: { label: "Diagnostics", run: () => setPage("diagnostics") },
    reloadTargets: { label: "Refresh Target List", run: () => void reloadTargets() },
    refresh: { label: "Refresh Current Scope", key: "F5", disabled: !connected, run: () => void operate({ kind: "refresh" }) },
    branch: { label: "Refresh Selected Branch", disabled: !actionReady, run: () => { if (selectedId.current != null) void operate({ kind: "refresh", id: selectedId.current }); } },
    pause: { label: prefs.background ? "Pause Background Discovery" : "Resume Background Discovery", checked: !prefs.background, run: () => changePrefs({ background: !prefs.background }) },
    followSelection: { label: "Follow selection", checked: prefs.highlightSelection, run: () => changePrefs({ highlightSelection: !preferences.current.highlightSelection }) },
    pickElements: { label: "Pick elements", key: `Hold ${prefs.pickerKey.label}`, checked: prefs.elementPicking,
      disabled: !connected, run: () => changePrefs({ elementPicking: !preferences.current.elementPicking }) },
    highlight: { label: "Toggle Checked Highlight", key: "Ctrl+H", disabled: !actionReady,
      checked: selected !== null && checked.has(selected), run: () => { if (selectedId.current != null) toggleHighlight(selectedId.current); } },
    clearHighlight: { label: "Clear Checked Highlights", disabled: !checked.size, run: clearHighlight },
    inspect: { label: "Refresh Selected Item", disabled: !actionReady, run: refreshDetails },
    reveal: { label: "Reveal in Tree", disabled: selected == null, run: () => revealElement(selectedId.current) },
    shortcuts: { label: "Keyboard Shortcuts", run: () => setDialog({ title: "Keyboard shortcuts", body: `Ctrl+O Choose target · Ctrl+F Search · Ctrl+H Highlight · F5 Refresh · Ctrl+, Settings. Turn on Pick elements, then hold ${prefs.pickerKey.label} and click an element in the target window to reveal it in the tree. Use the arrow keys to navigate results and expand tree branches.` }) },
    about: { label: "About", run: () => setDialog({ title: "UIA Inspector", body: "Version 0.2.0. Search and inspect the Windows UI Automation tree of a running application." }) },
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
        setWindowPicking(false);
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
  function split(event: ReactPointerEvent<HTMLDivElement>) {
    const node = event.currentTarget;
    const origin = event.clientX;
    const start = node.nextElementSibling?.getBoundingClientRect().width ?? prefs.detailsWidth;
    node.setPointerCapture(event.pointerId);
    function move(next: PointerEvent) {
      const width = Math.min(620, Math.max(290, start - (next.clientX - origin)));
      changePrefs({ detailsWidth: width });
    }
    node.addEventListener("pointermove", move);
    node.addEventListener("lostpointercapture", () => node.removeEventListener("pointermove", move), { once: true });
  }

  const state = pulse?.status;
  const selectedState = selected !== null && (!index.has(selected) || unavailable.has(selected) || (pulse != null && !connected))
    ? "Unavailable" : selected !== null && index.get(selected)?.[1] === "Stale" ? "Possibly stale" : undefined;
  const statusText = state?.connection === "Waiting" ? "Waiting for target" : state?.connection === "Unavailable" ? "Target unavailable"
    : state?.paused ? "Paused" : connected ? "Connected" : "No target";
  const pendingLabel = connected && (state?.partial || state?.pending) ? `${state.partial ? "Indexing" : "Refreshing"} · ${state.pending} pending` : undefined;
  const highlightItems = Array.from(checked, ([id, row]) => ({ key: String(id), name: label(index.get(id)?.[0] ?? row),
    description: !connected || !index.has(id) ? "Unavailable" : highlightStatus[id] }));
  const pickWindow = {
    label: "Pick window on screen",
    disabled: !canPick,
    checked: windowPicking,
    run: () => { setNotice(""); setWindowPicking(previous => !previous); },
  };
  return <div className="app" data-theme={prefs.theme} data-motion={prefs.reduceMotion ? "reduced" : "system"}
    style={{ "--text-scale": prefs.textScale / 100 } as CSSProperties}>
    <Menubar actions={actions}/>
    {pickerMode === "windows" && <div className="picker-instructions">
      <span role="status">Click a window to attach. <kbd>Esc</kbd> cancels.</span>
      <button type="button" className="text-button" onClick={() => setWindowPicking(false)}>Cancel</button>
    </div>}
    {state?.connection === "Waiting" && page === "inspector" && <div className="picker-instructions waiting-bar">
      <span role="status">{state.error ?? "The target closed. Waiting for it to reopen."}</span>
      <span className="tools"><button type="button" className="text-button" onClick={openTargets}>Choose another target</button>
        <button type="button" className="text-button" onClick={disconnect}>Disconnect</button></span>
    </div>}
    {!notice && info && <div className="notice info" role="status"><span>{info}</span><button aria-label="Dismiss" className="icon-button" onClick={() => setInfo("")}><Icon name="close"/></button></div>}
    {notice && <div className="notice" role="status"><span>{notice}</span><button aria-label="Dismiss" className="icon-button" onClick={() => setNotice("")}><Icon name="close"/></button></div>}
    {page === "targets" && <TargetPicker targets={targets} query={targetQuery} onQuery={setTargetQuery}
      recent={recent} openRecent={item => void openRecent(item)} forgetRecent={forgetRecent}
      choice={choice} onChoice={setChoice} selectedScope={targetScope} onScope={setTargetScope}
      loading={targetsLoading || attaching} error={targetsError} refresh={() => void reloadTargets()} connect={key => void connect(key)}
      cancel={target ? showWorkspace : undefined}
      pickWindow={<ActionButton className="window-pick with-icon" action={pickWindow}><Icon name="target"/>Pick window</ActionButton>}/>}
    {page === "settings" && <SettingsPage value={prefs} change={changePrefs} close={showWorkspace} saveError={saveError} retry={flushPreferences}
      reset={() => setDialog({ title: "Restore default settings?", body: "This restores the default appearance, layout, and inspection settings.", confirm: "Restore defaults", run: () => changePrefs(defaults) })}/>}
    {page === "diagnostics" && <DiagnosticsPage data={visibleEvents} status={state ?? null} target={target} treeView={prefs.treeView}
      close={showWorkspace} error={diagnosticsError}
      clear={() => setHiddenLogThrough(diagnostics?.log.at(-1)?.id ?? 0)}
      copy={() => setDialog({ title: "Copy diagnostics?", body: "This includes the target name, process ID, and provider messages.", confirm: "Copy", run: () => copy(JSON.stringify({ target, status: state, diagnostics: visibleEvents }, null, 2)) })}/>}
    {page === "inspector" && <main className="inspector">
      <header className="search-bar">
        <TargetSwitcher targets={targets} target={target} loading={targetsLoading || attaching} error={targetsError}
          refresh={() => void reloadTargets()} attach={connect} chooseWindow={actions.choose.run}
          pickWindow={{ ...pickWindow, label: windowPicking ? "Cancel window picking" : pickWindow.label }}/>
        <div className="search-field"><Icon name="search"/><input ref={searchInput} aria-label="Search Name or AutomationId"
          placeholder="Search Name or AutomationId" value={query} onChange={event => { setReveal(null); setQuery(event.target.value); }}
          onKeyDown={event => { if (event.key === "Escape") clearSearch(); }}/>
          {query ? <button type="button" aria-label="Clear search" title="Clear search" className="icon-button" onClick={() => { clearSearch(); searchInput.current?.focus(); }}><Icon name="close"/></button> : <kbd>Ctrl+F</kbd>}
        </div>
        <FiltersPopover filters={filters} change={next => { setReveal(null); setFilters(next); }} kinds={kinds} windows={windows}
          mode={mode} setMode={setMode} reset={() => { setFilters(filtersFor("both")); setMode("fuzzy"); }}/>
        <ActionButton action={actions.refresh} className="icon-button"><Icon name="refresh"/></ActionButton>
        <span className="toolbar-divider"/>
        <ActionButton action={actions.followSelection} className="icon-button toolbar-toggle"><Icon name="eye"/></ActionButton>
        <ActionButton action={actions.pickElements} className="icon-button toolbar-toggle"><Icon name="pickElement"/></ActionButton>
        <HighlightsMenu items={highlightItems} onRemove={item => toggleHighlight(Number(item))} clear={actions.clearHighlight}/>
        <ActionButton action={actions.details} className="icon-button"><Icon name="panel"/></ActionButton>
      </header>
      <div className="workspace" style={{ "--details-width": `${Math.max(290, prefs.detailsWidth)}px` } as CSSProperties}>
        <section className="tree-panel" aria-labelledby="tree-title">
          <header className="panel-header"><h2 id="tree-title">{searching ? "Search results" : "UI Automation tree"} <span className="quiet">
            {searching ? `${results.length.toLocaleString()} matches` : `${(state?.indexed ?? 0).toLocaleString()} indexed`}</span>
            {state?.partial && connected && <FreshnessMark label="The index is still loading"/>}</h2>
            <div className="tools">
              {searching && <><select aria-label="Sort results" value={sort} onChange={event => setSort(event.target.value as Preferences["sort"])}>
                {sortOptions.map(([value, title]) => <option key={value} value={value}>{title}</option>)}
              </select><button className="text-button" onClick={clearSearch}>Back to tree</button></>}
              <ActionButton action={actions.branch} className="icon-button"><Icon name="refresh"/></ActionButton><ElementPanelMenu actions={actions}/>
            </div>
          </header>
          <VirtualRows key={`${sessionId}:${searching}`} tree rows={searching ? resultRows : tree} estimate={30} name="Elements" selected={selected}
            identify={row => row.entry[0].id} choose={chooseRow} reveal={searching ? null : reveal} scroll={treeScroll} scrollKey={searching ? "search" : "tree"}
            header={<div className="tree-columns" aria-hidden><span>Element</span><span>Control type</span><span><Icon name="target"/></span></div>}
            contentWidth={searching ? undefined : minTreeWidth} horizontal={searching ? undefined : treeHorizontal} indent={row => treeIndent(row.depth)}
            highlight={toggleHighlight} hover={hover} onTreeKey={searching ? undefined : (key, row) => {
              const node = row.entry[0];
              if (key === "ArrowRight" && !row.expanded && row.hasChildren) toggleBranch(node.id);
              else if (key === "ArrowLeft" && row.expanded) toggleBranch(node.id);
              else if (key === "ArrowLeft" && node.parent != null) return node.parent;
              else if (key === "ArrowRight" && row.expanded) return children.get(node.id)?.[0][0].id;
            }}
            render={(row, focused, setFocused) => {
              const node = row.entry[0];
              return <TreeItem row={row} focused={focused} selected={selected === node.id} checked={checked.has(node.id)} disabled={!connected && !checked.has(node.id)}
                select={() => { setFocused(node.id); chooseRow(node.id); }} context={searching ? rowContext(node) : ""} fullIds={prefs.fullIds} searching={searching}
                toggle={() => { setFocused(node.id); toggleBranch(node.id); }} onContext={showContext} state={rowState(row.entry)}
                highlight={() => { setFocused(node.id); toggleHighlight(node.id); }} hover={hover} reveal={() => revealElement(node.id)}/>;
            }}/>
          {!(searching ? resultRows : tree).length && <p className="empty tree-empty">{searching ? "No indexed elements match this search."
            : state?.partial ? "Discovering target windows…" : "No indexed windows."}</p>}
        </section>
        {prefs.showDetails && <><div className="splitter details-split" role="separator" aria-label="Details width" aria-orientation="vertical" tabIndex={0}
          onPointerDown={split} onKeyDown={event => { if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
            event.preventDefault(); changePrefs({ detailsWidth: Math.min(620, Math.max(290, prefs.detailsWidth + (event.key === "ArrowLeft" ? 12 : -12))) });
          } }}/>
        <DetailPanel key={selected ?? "empty"} row={selectedRow} context={selectedRow ? rowContext(selectedRow) : ""} state={selectedState}
          error={liveDetails?.error ?? ""} loading={liveDetails?.loading ?? false} actions={actions} setProperty={setProperty} copy={copy}
          values={liveDetails?.values} updates={liveDetails?.updates ?? []}/></>}
      </div>
    </main>}
    <footer className="status-bar"><button className="state-button" onClick={actions.diagnostics.run} title={pendingLabel ?? "Open Diagnostics"}>
      <span aria-live="polite"><Badge state={statusText}/></span>{pendingLabel && <FreshnessMark label={pendingLabel}/>}</button>
      {target && <span className="truncate" title={target.name}>{target.name} · PID {target.pid}</span>}
      {state?.event_warning && <span className="warning">Event subscription issue</span>}
      <span className="footer-spacer"/>
      {pulse?.last_update && <span title="Last successful index update">Updated {timestamp(pulse.last_update)}</span>}
    </footer>
    {context && <div className="context-scrim" onPointerDown={() => setContext(null)}><div className="context-menu menu-content"
      style={{ left: context.x, top: context.y }} onPointerDown={event => event.stopPropagation()} role="menu" aria-label="Element actions">
      {["highlight", "reveal", "inspect", "branch", "copyName", "copyAid"].map((name, index) =>
        <button className="menu-item" role="menuitem" autoFocus={index === 0} key={name} disabled={actions[name].disabled}
          onClick={() => { setContext(null); actions[name].run(); }}>{actions[name].label}</button>)}
    </div></div>}
    {dialog && <Dialog value={dialog} close={() => setDialog(null)}/>}
  </div>;
}

createRoot(document.getElementById("root")!).render(<App/>);

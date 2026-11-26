import { useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import * as Menu from "@radix-ui/react-dropdown-menu";
import { label, seconds, timestamp, type Diagnostic, type ElementRow, type Entry, type Filters, type Inspection, type Preferences, type Scope, type Sort, type Status, type Target, type TreeRow, type WatchInfo, type WatchUpdate } from "./model";

export type Action = { label: string; run: () => void; disabled?: boolean; key?: string; checked?: boolean };
export type Actions = Record<string, Action>;

const menus: [string, string[]][] = [
  ["File", ["choose", "disconnect", "settings", "exit"]],
  ["Edit", ["copy", "copyName", "copyAid", "copyProperty", "selectAll"]],
  ["View", ["focus", "tree", "details", "resetLayout", "diagnostics"]],
  ["Target", ["reloadTargets", "refresh", "branch", "pause"]],
  ["Inspect", ["highlight", "hold", "clearHighlight", "inspect", "reveal", "watch", "unwatch"]],
  ["Help", ["shortcuts", "about"]],
];

function MenuItems({ names, actions }: { names: string[]; actions: Actions }) {
  return <>{names.map(name => {
    const action = actions[name];
    return <Menu.Item key={name} disabled={action.disabled} className="menu-item" onSelect={action.run}>
      <span>{action.checked === undefined ? "" : action.checked ? "✓ " : ""}{action.label}</span>
      {action.key && <kbd>{action.key}</kbd>}
    </Menu.Item>;
  })}</>;
}

export function Menubar({ actions }: { actions: Actions }) {
  return <nav aria-label="Application menu" className="menubar">
    {menus.map(([group, names]) => <Menu.Root key={group}>
      <Menu.Trigger className="menu-trigger">{group}</Menu.Trigger>
      <Menu.Portal><Menu.Content className="menu-content" align="start" sideOffset={4}>
        <MenuItems names={names} actions={actions}/>
      </Menu.Content></Menu.Portal>
    </Menu.Root>)}
  </nav>;
}

export function ActionButton({ action, children, className = "" }: {
  action: Action; children?: ReactNode; className?: string;
}) {
  return <button type="button" className={className} disabled={action.disabled} onClick={action.run}
    title={action.key ? `${action.label} (${action.key})` : action.label} aria-pressed={action.checked}>
    {children ?? action.label}
  </button>;
}

export function TargetPicker({ targets, query, onQuery, choice, onChoice, selectedScope, onScope,
  loading, error, refresh, connect, cancel }: {
  targets: Target[]; query: string; onQuery: (value: string) => void; choice: string | null;
  onChoice: (key: string) => void; selectedScope: Scope; onScope: (scope: Scope) => void;
  loading: boolean; error: string; refresh: () => void; connect: (key: string) => void; cancel?: () => void;
}) {
  const [expanded, setExpanded] = useState<Set<number>>(new Set());
  const groups = useMemo(() => {
    const windows = new Map<number, Target[]>();
    for (const item of targets) if (item.scope === "window") {
      const group = windows.get(item.pid) ?? [];
      group.push(item); windows.set(item.pid, group);
    }
    return targets.filter(target => target.scope === "process")
      .sort((a, b) => a.name.localeCompare(b.name))
      .map(target => ({ target, windows: windows.get(target.pid) ?? [] }));
  }, [targets]);
  const term = query.trim().toLowerCase();
  const matches = (target: Target) => !term || target.name.toLowerCase().includes(term) || String(target.pid).includes(term);
  const visible = groups.filter(group => matches(group.target) || group.windows.some(matches));
  function toggle(pid: number) {
    setExpanded(old => {
      const next = new Set(old);
      if (next.has(pid)) next.delete(pid); else next.add(pid);
      return next;
    });
  }
  const chosen = targets.find(target => target.key === choice);
  return <main className="picker-page">
    <section className="picker panel" aria-labelledby="picker-title">
      <header className="picker-header"><div><h1 id="picker-title">Choose a target</h1>
        <p>Select a running application to inspect.</p></div>
        <button onClick={refresh} disabled={loading}>Refresh</button></header>
      <div className="picker-search">
        <label className="search-field"><span aria-hidden>⌕</span><input aria-label="Filter targets" autoFocus
          value={query} onChange={event => onQuery(event.target.value)} placeholder="Filter by process, PID, or window title"/></label>
        <div className="segmented" aria-label="Target scope">
          <button aria-pressed={selectedScope === "process"} onClick={() => onScope("process")}>Processes</button>
          <button aria-pressed={selectedScope === "window"} onClick={() => onScope("window")}>Windows</button>
        </div>
      </div>
      <div className="target-table headings" aria-hidden><span>Application or window</span><span>PID</span><span>Scope</span></div>
      <div className="target-list" aria-label="Available targets">
        {loading && !targets.length && <div className="empty">Finding running targets…</div>}
        {!visible.length && !loading && <div className="empty">{error || (term ? "No targets match this filter." : "No selectable windows found.")}</div>}
        {visible.map(group => {
          const { target, windows } = group;
          const open = selectedScope === "window" || expanded.has(target.pid) || (term !== "" && windows.some(matches));
          return <div key={target.pid} className="target-group">
            <div className={`target-table target-row ${choice === target.key ? "active" : ""}`}>
              <div className="target-identity">
                <button className="icon-button disclosure" aria-label={`Windows for ${target.name}`} aria-expanded={open}
                  disabled={!windows.length || selectedScope === "window"} onClick={() => toggle(target.pid)}>{open ? "⌄" : "›"}</button>
                <span className="app-glyph" aria-hidden>▣</span>
                <button className="target-name" aria-pressed={choice === target.key} onClick={() => onChoice(target.key)}
                  onDoubleClick={() => connect(target.key)}>{target.name}</button>
              </div>
              <span className="mono quiet">{target.pid}</span>
              <span className="quiet">{windows.length} {windows.length === 1 ? "window" : "windows"}</span>
            </div>
            {open && windows.filter(window => matches(target) || matches(window)).map(window => <button key={window.key}
              className={`target-table window-row ${choice === window.key ? "active" : ""}`}
              aria-pressed={choice === window.key} onClick={() => onChoice(window.key)} onDoubleClick={() => connect(window.key)}>
              <span className="truncate" title={window.name}>{window.name}</span><span className="mono quiet">{window.pid}</span><span className="quiet">One window</span>
            </button>)}
          </div>;
        })}
      </div>
      <footer className="picker-footer"><span aria-live="polite" className={error && targets.length ? "error" : "quiet"}>
        {error && targets.length ? error : loading ? "Refreshing target list…" : `${visible.length} ${visible.length === 1 ? "process" : "processes"}`}
      </span><div>{cancel && <button onClick={cancel}>Cancel</button>}
        <button className="primary" disabled={!chosen || loading} onClick={() => chosen && connect(chosen.key)}>Inspect</button></div></footer>
    </section>
  </main>;
}

export function VirtualRows<T>({ rows, estimate, name, selected, identify, render, choose, activate, onTreeKey, tree, reveal }:
  { rows: T[]; estimate: number; name: string; selected: number | null; identify: (row: T) => number;
    render: (row: T) => ReactNode; choose: (id: number) => void; onTreeKey?: (key: string, row: T) => void;
    activate?: () => void;
    tree?: boolean; reveal?: { id: number; request: number } | null }) {
  const parent = useRef<HTMLDivElement>(null);
  const lastReveal = useRef(0);
  const virtual = useVirtualizer({ count: rows.length, getScrollElement: () => parent.current, estimateSize: () => estimate,
    getItemKey: index => identify(rows[index]), overscan: 8 });
  const index = rows.findIndex(row => identify(row) === selected);
  if (reveal && reveal.request !== lastReveal.current) {
    const revealIndex = rows.findIndex(row => identify(row) === reveal.id);
    if (revealIndex !== -1) {
      lastReveal.current = reveal.request;
      requestAnimationFrame(() => virtual.scrollToIndex(revealIndex, { align: "auto" }));
    }
  }
  function onKey(event: KeyboardEvent<HTMLDivElement>) {
    if (event.target !== event.currentTarget || rows.length === 0) return;
    const { key } = event;
    if (key === "Enter") {
      event.preventDefault();
      if (index >= 0 && activate) activate();
      else choose(identify(rows[Math.max(0, index)]));
      return;
    }
    if (onTreeKey && (key === "ArrowLeft" || key === "ArrowRight") && index >= 0) {
      event.preventDefault();
      onTreeKey(key, rows[index]);
      return;
    }
    const next = key === "ArrowDown" ? Math.min(index + 1, rows.length - 1) : key === "ArrowUp" ? Math.max(index - 1, 0)
      : key === "Home" ? 0 : key === "End" ? rows.length - 1 : -1;
    if (next < 0) return;
    event.preventDefault(); choose(identify(rows[next])); virtual.scrollToIndex(next, { align: "auto" });
  }
  const activeShown = index >= 0 && virtual.getVirtualItems().some(item => item.index === index);
  const rowHeight = estimate;
  return <div ref={parent} className="virtual is-scroll" tabIndex={0} role={tree ? "tree" : "listbox"} aria-label={name}
    aria-activedescendant={activeShown ? `${name}-${selected}` : undefined} onKeyDown={onKey}>
    <div style={{ height: virtual.getTotalSize(), position: "relative" }}>
      {virtual.getVirtualItems().map(item => <div key={item.key} style={{
        position: "absolute", insetInline: 0, top: 0, height: rowHeight, transform: `translateY(${item.start}px)`,
      }}>{render(rows[item.index])}</div>)}
    </div>
  </div>;
}

export function Badge({ state }: { state: string }) {
  return <span className={`badge state-${state.toLowerCase().replaceAll(" ", "-")}`}>{state}</span>;
}

export function FiltersPopover({ filters, change, kinds, windows, reset }: {
  filters: Filters; change: (value: Filters) => void; kinds: string[]; windows: ElementRow[]; reset: () => void;
}) {
  const [typeQuery, setTypeQuery] = useState("");
  const count = Number(filters.field !== "both") + Number(filters.types.length > 0) + Number(filters.windows.length > 0)
    + Number(filters.freshness !== "all") + Number(filters.visibility !== "all");
  return <details className="filters"><summary>Filters{count > 0 ? ` · ${count}` : ""}</summary>
    <div className="filter-content">
      <label>Search field<select value={filters.field} onChange={event => change({ ...filters, field: event.target.value as Filters["field"] })}>
        <option value="both">Name and AutomationId</option><option value="name">Name only</option><option value="aid">AutomationId only</option>
      </select></label>
      <label>Control type<input value={typeQuery} onChange={event => setTypeQuery(event.target.value)} placeholder="Find control types"/></label>
      <div className="check-list" aria-label="Control types">{kinds.filter(kind => kind.toLowerCase().includes(typeQuery.toLowerCase())).map(kind =>
        <label key={kind}><input type="checkbox" checked={filters.types.includes(kind)} onChange={event => change({
          ...filters, types: event.target.checked ? [...filters.types, kind] : filters.types.filter(type => type !== kind),
        })}/>{kind}</label>)}</div>
      <div className="check-list" aria-label="Window scope">{windows.map(window => <label key={window.id}>
        <input type="checkbox" checked={filters.windows.includes(window.id)} onChange={event => change({
          ...filters, windows: event.target.checked ? [...filters.windows, window.id] : filters.windows.filter(id => id !== window.id),
        })}/>{label(window)}</label>)}</div>
      <label>Freshness<select value={filters.freshness} onChange={event => change({ ...filters, freshness: event.target.value as Filters["freshness"] })}>
        <option value="all">All states</option><option value="current">Current</option><option value="stale">Possibly stale</option><option value="unavailable">Unavailable</option>
      </select></label>
      <label>Visibility<select value={filters.visibility} onChange={event => change({ ...filters, visibility: event.target.value as Filters["visibility"] })}>
        <option value="all">All</option><option value="visible">On-screen</option><option value="hidden">Off-screen</option><option value="unknown">Unknown</option>
      </select></label>
      <div className="filter-footer"><button onClick={reset}>Clear filters</button>
        <button onClick={event => { (event.currentTarget.closest("details") as HTMLDetailsElement).open = false; }}>Close</button></div>
    </div>
  </details>;
}

export function ElementPanelMenu({ actions }: { actions: Actions }) {
  return <Menu.Root><Menu.Trigger aria-label="Element actions" className="icon-button">⋯</Menu.Trigger>
    <Menu.Portal><Menu.Content className="menu-content" align="end" sideOffset={4}>
      <MenuItems names={["highlight", "hold", "reveal", "inspect", "branch", "watch", "unwatch", "copyName", "copyAid"]} actions={actions}/>
    </Menu.Content></Menu.Portal>
  </Menu.Root>;
}

export function TreeItem({ row, selected, select, toggle, onContext, state }: {
  row: TreeRow; selected: boolean; select: () => void; toggle: () => void; onContext: (x: number, y: number) => void; state?: string;
}) {
  const [element] = row.entry;
  return <div role="treeitem" aria-expanded={row.hasChildren ? row.expanded : undefined} aria-selected={selected} aria-level={row.depth + 1}
    className={`tree-row ${selected ? "active" : ""}`} id={`Tree-${element.id}`} style={{ paddingInlineStart: 8 + row.depth * 16 }}
    onClick={event => { event.currentTarget.closest<HTMLDivElement>(".virtual")?.focus(); select(); }}
    onContextMenu={event => { event.preventDefault(); select(); onContext(event.clientX, event.clientY); }}
    title={label(element)}>
    {row.hasChildren ? <button tabIndex={-1} className="tree-toggle" aria-label={row.expanded ? "Collapse" : "Expand"}
      onClick={event => { event.stopPropagation(); toggle(); }}>{row.expanded ? "⌄" : "›"}</button> : <span className="tree-spacer"/>}
    <span className="node-glyph" aria-hidden>{row.depth === 0 ? "▣" : "◇"}</span>
    <span className="truncate">{label(element)}</span>{state && <Badge state={state}/>}
  </div>;
}

export function ResultItem({ row, selected, select, highlight, open, context, state, fullIds }: {
  row: ElementRow; selected: boolean; select: () => void; highlight: () => void; open: (x: number, y: number) => void;
  context: string; state?: string; fullIds: boolean;
}) {
  return <div role="option" aria-selected={selected} id={`Results-${row.id}`} className={`result-row ${selected ? "active" : ""}`}
    onClick={event => { event.currentTarget.closest<HTMLDivElement>(".virtual")?.focus(); select(); }}
    onDoubleClick={highlight} onContextMenu={event => { event.preventDefault(); select(); open(event.clientX, event.clientY); }}>
    <div className="result-symbol" aria-hidden>◇</div>
    <div className="result-copy"><div className="result-main"><strong className="truncate" title={label(row)}>{label(row)}</strong>
      <span className="type-chip">{row.control_type || "Unknown type"}</span>{state && <Badge state={state}/>}</div>
      <div className="result-sub truncate" title={[row.automation_id, context].filter(Boolean).join(" · ")}>
        {row.automation_id && <code className={fullIds ? "full-aid" : ""}>{row.automation_id}</code>}
        <span className="quiet">{context}</span>
      </div>
    </div>
  </div>;
}

export function DetailPanel({ row, context, state, details, error, loading, actions, selectedProperty, setProperty,
  watch, updates, startWatch, refreshPatterns }: {
  row: ElementRow | null; context: string; state?: string; details: Inspection | null; error: string; loading: boolean;
  actions: Actions; selectedProperty: string; setProperty: (value: string) => void;
  watch?: WatchInfo; updates: WatchUpdate[]; startWatch: (fields: string) => void; refreshPatterns: () => void;
}) {
  const [watchFields, setWatchFields] = useState("");
  const [watchOpen, setWatchOpen] = useState(false);
  const simple: [string, string | null][] = details && row ? [
    ["Name", details.element.name], ["AutomationId", details.element.automation_id], ["Control type", details.element.control_type],
    ...details.properties,
  ] : row ? [["Name", row.name], ["AutomationId", row.automation_id], ["Control type", row.control_type]] : [];
  return <section className="panel details-panel" aria-labelledby="details-title">
    <header className="panel-header"><h2 id="details-title">Details</h2><div className="tools">
      <ActionButton action={actions.highlight} className="icon-button">◎</ActionButton>
      <ActionButton action={actions.inspect} className="icon-button">↻</ActionButton><ElementPanelMenu actions={actions}/>
    </div></header>
    {!row ? <div className="empty detail-empty">Select an element to view its properties.</div> : <div className="detail-scroll" key={row.id}>
      <div className="element-identity">
        <div className="element-type"><span className="node-glyph" aria-hidden>◇</span>{row.control_type ?? "Unknown type"}{state && <Badge state={state}/>}</div>
        <h2>{label(row)}</h2><div className="identity-id mono">{row.automation_id || "No AutomationId"} <span>· [#{row.id}]</span></div>
        {context && <p className="quiet">{context}</p>}
      </div>
      <div className="detail-actions"><ActionButton action={actions.hold}/><ActionButton action={actions.watch}/>
        <button onClick={() => setWatchOpen(value => !value)} aria-expanded={watchOpen}>Watch fields</button></div>
      {watchOpen && <form className="watch-form" onSubmit={event => { event.preventDefault(); startWatch(watchFields); setWatchOpen(false); }}>
        <label>Fields<input value={watchFields} onChange={event => setWatchFields(event.target.value)} placeholder="bounds, selected, visible"/></label>
        <button type="submit" disabled={actions.watch.disabled}>Start watch</button></form>}
      {error && <p className="inline-error" role="status">{error}</p>}
      {loading && <p className="inline-status" role="status">Reading live properties…</p>}
      <section className="detail-section"><h3>Properties</h3>
        <dl className="properties">{simple.map(([name, value]) => <div key={name} className={selectedProperty && selectedProperty === value ? "focused-property" : ""}>
          <dt title={name}>{name}</dt><dd><button type="button" title={value ?? "Unavailable"} onFocus={() => setProperty(value ?? "")}
            onClick={() => setProperty(value ?? "")}>{value ?? "Unavailable"}</button></dd>
        </div>)}</dl>
      </section>
      <details className="detail-section" onToggle={event => { if (event.currentTarget.open && !details) refreshPatterns(); }}>
        <summary>Supported patterns {details ? <span className="quiet">{details.patterns.length}</span> : null}</summary>
        {details && <ul className="patterns">{details.patterns.length ? details.patterns.map(pattern => <li key={pattern}>{pattern}</li>) : <li className="quiet">No supported patterns reported.</li>}</ul>}
      </details>
      <details className="detail-section"><summary>Diagnostics</summary><dl className="properties">
        <div><dt>Last validation</dt><dd>{timestamp(details?.element.validated_at ?? row.validated_at)}</dd></div>
        <div><dt>Indexed</dt><dd>{timestamp(row.discovered_at)}</dd></div>
      </dl></details>
      <details className="detail-section" open={!!watch}><summary>Watch updates {watch && <span className="quiet">{watch.available ? "Active" : "Unavailable"}</span>}</summary>
        {watch && <div className="watch-header"><span>{watch.options.fields.join(", ") || "All properties"}</span><ActionButton action={actions.unwatch}/></div>}
        {updates.length ? <ul className="watch-log">{updates.map((update, index) => <li key={index}>{update.changes.map(change =>
          <div key={change.field}><strong>{change.field}</strong><span>{change.previous ?? "Unavailable"} → {change.current ?? "Unavailable"}</span></div>)}</li>)}</ul>
          : <p className="quiet section-copy">{watch ? "Waiting for changes." : "Start a watch to see changes to this element."}</p>}
      </details>
    </div>}
  </section>;
}

export const sortOptions: [Sort, string][] = [["relevance", "Best match"], ["name", "Name"], ["aid", "AutomationId"], ["type", "Control type"]];

export function SettingsPage({ value, change, close, reset, saveError, retry }: {
  value: Preferences; change: (patch: Partial<Preferences>) => void; close: () => void; reset: () => void;
  saveError: string; retry: () => void;
}) {
  const select = <K extends keyof Preferences>(key: K, title: string, options: readonly (readonly [string, string])[]) =>
    <label className="setting-row"><span>{title}</span><select value={String(value[key])} onChange={event => change({ [key]: event.target.value })}>
      {options.map(([key, label]) => <option key={key} value={key}>{label}</option>)}</select></label>;
  const toggle = (key: keyof Preferences, title: string) =>
    <label className="setting-row"><span>{title}</span><input type="checkbox" checked={Boolean(value[key])}
      onChange={event => change({ [key]: event.target.checked })}/></label>;
  const number = (key: "reconcileMin" | "reconcileMax" | "highlightThickness", title: string, max: number) =>
    <label className="setting-row"><span>{title}</span><input key={value[key]} type="number" min="1" max={max} defaultValue={value[key]}
      onBlur={event => { const next = event.target.valueAsNumber; if (Number.isInteger(next) && next >= 1 && next <= max) change({ [key]: next }); }}
      onKeyDown={event => { if (event.key === "Enter") event.currentTarget.blur(); }}/></label>;
  return <main className="settings-page is-scroll"><div className="page-width">
    <header className="page-header"><h1 tabIndex={-1}>Settings</h1><button onClick={close}>Done</button></header>
    {saveError && <div className="inline-error" role="alert">{saveError} <button onClick={retry}>Retry saving</button></div>}
    <div className="setting-grid">
      <section className="panel setting-group"><h2>General</h2>
        {toggle("restoreWindow", "Restore window size and position")}{toggle("restorePanels", "Restore panel layout")}
        {toggle("confirmDisconnect", "Confirm before disconnecting")}{toggle("restoreTargetPicker", "Remember target picker filters")}
      </section>
      <section className="panel setting-group"><h2>Search</h2>
        {select("matchMode", "Default match mode", [["fuzzy", "Fuzzy"], ["exact", "Exact"]])}
        {select("searchField", "Default search field", [["both", "Name and AutomationId"], ["name", "Name"], ["aid", "AutomationId"]])}
        {select("sort", "Default sort", sortOptions)}{toggle("fullIds", "Show full AutomationIds")}
      </section>
      <section className="panel setting-group"><h2>Discovery and freshness</h2>
        {toggle("background", "Background discovery")}{toggle("events", "Event-driven refresh")}
        {select("treeView", "UI Automation tree", [["raw", "Raw view"], ["control", "Control view"]])}
        {number("reconcileMin", "Minimum reconciliation interval (s)", 86400)}
        {number("reconcileMax", "Maximum reconciliation interval (s)", 86400)}
        <p className="quiet section-copy">Raw view includes the broadest exposed hierarchy. Control view focuses on interactive controls. Some virtualized elements appear when the target realizes them.</p>
      </section>
      <section className="panel setting-group"><h2>Highlighting</h2>
        <label className="setting-row"><span>Border color</span><input type="color" value={value.highlightColor}
          onChange={event => change({ highlightColor: event.target.value })}/></label>
        {number("highlightThickness", "Border thickness (px)", 12)}{toggle("highlightLabels", "Show element ID label")}
        {toggle("autoHighlight", "Highlight selected items automatically")}
        <div className="highlight-preview"><span style={{ borderColor: value.highlightColor, borderWidth: value.highlightThickness }}>
          {value.highlightLabels && <small style={{ backgroundColor: value.highlightColor }}>#17</small>}Preview</span></div>
      </section>
      <section className="panel setting-group"><h2>Appearance</h2>
        {select("theme", "Theme", [["dark", "Dark"], ["light", "Light"], ["system", "Follow system"]])}
        <label className="setting-row"><span>Text size</span><select value={value.textScale} onChange={event => change({ textScale: Number(event.target.value) })}>
          <option value={100}>System default</option><option value={112}>112%</option><option value={125}>125%</option>
        </select></label>
        {toggle("reduceMotion", "Reduce motion")}
      </section>
    </div>
    <button className="restore" onClick={reset}>Restore defaults</button>
  </div></main>;
}

export function DiagnosticsPage({ data, status, target, treeView, error, close, copy, clear }: {
  data: Diagnostic | null; status: Status | null; target: Target | null; treeView: string; error: string;
  close: () => void; copy: () => void; clear: () => void;
}) {
  const [severity, setSeverity] = useState("All");
  const [query, setQuery] = useState("");
  const [selection, setSelection] = useState<number | null>(null);
  const logs = (data?.log ?? []).filter(entry => (severity === "All" || severity === entry.severity)
    && `${entry.area} ${entry.message}`.toLowerCase().includes(query.toLowerCase()));
  const selected = logs.find(entry => entry.id === selection);
  return <main className="diagnostics-page"><div className="page-width">
    <header className="page-header"><h1 tabIndex={-1}>Diagnostics</h1><div>
      <button disabled={!data} onClick={copy}>Copy diagnostics</button><button disabled={!logs.length} onClick={clear}>Clear displayed events</button>
      <button onClick={close}>Done</button></div></header>
    {error && <div className="inline-error" role="status">{error}</div>}
    <section className="panel diagnostic-summary">
      <div><span>Target</span><strong>{target?.name ?? "No target"}</strong></div>
      <div><span>Tree view</span><strong>{treeView === "control" ? "Control" : "Raw"}</strong></div>
      <div><span>Discovery</span><strong>{status?.paused ? "Paused" : status?.connection ?? "Idle"}</strong></div>
      <div><span>Reconciled</span><strong>{timestamp(data?.last_reconciled)}</strong></div>
      <div><span>Events</span><strong>{status?.event_warning ? "Subscription issue" : target ? "See settings" : "Idle"}</strong></div>
    </section>
    <div className="metrics">{[
      ["Indexed elements", status?.indexed ?? 0], ["Pending jobs", status?.pending ?? 0],
      ["Recent scan", seconds(data?.scan_step.last)], ["Event count", data?.events ?? 0],
    ].map(([name, value]) => <div className="panel metric" key={name}><span>{name}</span><strong>{value}</strong></div>)}</div>
    <section className="panel event-panel"><header className="panel-header"><h2>Event log</h2><div className="tools">
      <select aria-label="Severity" value={severity} onChange={event => setSeverity(event.target.value)}>
        <option>All</option><option>Error</option><option>Warning</option><option>Info</option>
      </select><input aria-label="Search events" value={query} onChange={event => setQuery(event.target.value)} placeholder="Search events"/>
    </div></header>
      <div className="log-row headings" aria-hidden><span>Time</span><span>Severity</span><span>Area</span><span>Message</span></div>
      {logs.length ? <VirtualRows rows={logs} estimate={36} name="DiagnosticEvents" selected={selection} identify={entry => entry.id}
        choose={setSelection} render={entry => <div role="option" aria-selected={entry.id === selection} id={`DiagnosticEvents-${entry.id}`}
          className={`log-row ${entry.id === selection ? "active" : ""}`} onClick={() => setSelection(entry.id)}>
          <span className="mono quiet">{timestamp(entry.at)}</span><span className={entry.severity === "Error" ? "error" : ""}>{entry.severity}</span>
          <span>{entry.area}</span><span className="truncate" title={entry.message}>{entry.message}</span></div>}/>
        : <div className="empty">No events to show.</div>}
      {selected && <div className="log-detail">{selected.message}</div>}
    </section>
  </div></main>;
}

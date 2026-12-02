import { useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import * as Menu from "@radix-ui/react-dropdown-menu";
import { defaults, label, seconds, timestamp, type Diagnostic, type ElementRow, type Entry, type Filters, type PickerKey, type Preferences, type RecentTarget, type Scope, type Sort, type Status, type Target, type TreeRow, type WatchUpdate, type WatchValues } from "./model";
import { Icon, TypeIcon } from "./icons";
import { treeGuides, treeIndent } from "./tree-layout";

export type Action = { label: string; run: () => void; disabled?: boolean; key?: string; checked?: boolean };
export type Actions = Record<string, Action>;

const menus: [string, string[]][] = [
  ["File", ["choose", "disconnect", "settings", "exit"]],
  ["Edit", ["copy", "copyName", "copyAid", "copyProperty", "selectAll"]],
  ["View", ["focus", "details", "resetLayout", "diagnostics"]],
  ["Target", ["reloadTargets", "refresh", "branch", "pause"]],
  ["Inspect", ["followSelection", "highlight", "clearHighlight", "inspect", "reveal"]],
  ["Help", ["shortcuts", "about"]],
];

function MenuItems({ names, actions }: { names: string[]; actions: Actions }) {
  return <>{names.map(name => {
    const action = actions[name];
    return <Menu.Item key={name} disabled={action.disabled} className="menu-item" onSelect={action.run}>
      <span className="menu-label">{action.checked && <Icon name="check"/>}{action.label}</span>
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
    title={action.key ? `${action.label} (${action.key})` : action.label} aria-label={action.label} aria-pressed={action.checked}>
    {children ?? action.label}
  </button>;
}

export function TargetSwitcher({ targets, target, loading, error, refresh, attach, chooseWindow, pickWindow }: {
  targets: Target[]; target: Target | null; loading: boolean; error: string; refresh: () => void;
  attach: (key: string) => Promise<boolean>; chooseWindow: () => void; pickWindow: Action;
}) {
  const [open, setOpen] = useState(false);
  const apps = useMemo(() => targets.filter(item => item.scope === "process").sort((a, b) => a.name.localeCompare(b.name)), [targets]);
  const application = apps.find(item => item.pid === target?.pid)?.name ?? target?.name ?? "Choose target";
  const scope = target?.scope === "window" ? target.name : "All windows";
  return <Menu.Root open={open} onOpenChange={next => { setOpen(next); if (next) refresh(); }}>
    <Menu.Trigger className="target-switch" aria-label={`Switch target application, ${application}, ${scope}`}>
      <Icon name="app"/><strong className="truncate">{application}</strong><span className="target-scope truncate" title={scope}>{scope}</span><Icon name="down"/>
    </Menu.Trigger>
    <Menu.Portal><Menu.Content className="menu-content switch-menu" align="start" sideOffset={5}>
      <Menu.Label className="menu-note">Available applications</Menu.Label>
      {loading && <p className="menu-note" role="status">{apps.length ? "Refreshing targets…" : "Finding targets…"}</p>}
      {error && <p className="menu-note error" role="alert">{error}</p>}
      {!loading && !error && !apps.length && <p className="menu-note">No inspectable applications found.</p>}
      <div className="menu-list">{apps.map(item => <Menu.Item key={item.pid} className="menu-item" disabled={loading} onSelect={event => {
        event.preventDefault(); void attach(item.key).then(success => { if (success) setOpen(false); });
      }}><Icon name="app"/><span className="menu-identity"><strong className="truncate">{item.name}</strong><span className="quiet">PID {item.pid}</span></span>{item.pid === target?.pid && <span aria-label="Current application"><Icon name="check"/></span>}</Menu.Item>)}</div>
      <Menu.Separator className="menu-rule"/>
      <Menu.Item className="menu-item" disabled={pickWindow.disabled} onSelect={pickWindow.run}>
        <span className="menu-label"><Icon name="target"/>{pickWindow.label}</span>
      </Menu.Item>
      <Menu.Item className="menu-item" onSelect={chooseWindow}><span className="menu-label"><Icon name="app"/>Choose a window…</span></Menu.Item>
    </Menu.Content></Menu.Portal>
  </Menu.Root>;
}

export function HighlightsMenu({ items, onRemove, clear }: {
  items: { key: string; name: string; description?: string }[];
  onRemove: (key: string) => void; clear: Action;
}) {
  return <Menu.Root><Menu.Trigger className="tracked-trigger" aria-label={`Highlights, ${items.length} checked`}>
    <Icon name="target"/><span>Highlights</span><span className="tracking-count">{items.length}</span>
  </Menu.Trigger><Menu.Portal><Menu.Content className="menu-content" align="end" sideOffset={5}>
    {items.length ? <><div className="menu-list">{items.map(item => <Menu.Item key={item.key} className="menu-item" aria-label={`Remove ${item.name}`} onSelect={event => {
      event.preventDefault(); onRemove(item.key);
    }}><span className="menu-identity"><strong className="truncate" title={item.name}>{item.name}</strong>{item.description && <span className="quiet">{item.description}</span>}</span><Icon name="close"/></Menu.Item>)}</div>
      <Menu.Separator className="menu-rule"/><Menu.Item className="menu-item" onSelect={clear.run}>{clear.label}</Menu.Item></>
      : <p className="menu-note">No highlights checked.</p>}
  </Menu.Content></Menu.Portal></Menu.Root>;
}

const recentState: Record<RecentTarget["state"], string> = { running: "Running", missing: "Not running", ambiguous: "Several running" };

function RecentTargets({ items, open, forget, disabled }: {
  items: RecentTarget[]; open: (item: RecentTarget) => void; forget: (item: RecentTarget) => void; disabled: boolean;
}) {
  return <section className="recent-targets" aria-labelledby="recent-title">
    <h2 id="recent-title" className="recent-title">Recent targets</h2>
    {items.map(item => <div key={item.index} className="recent-row">
      <span className="app-glyph"><Icon name="app"/></span>
      <span className="menu-identity"><strong className="truncate" title={item.name}>{item.name}</strong>
        <span className="quiet truncate">{item.scope === "window" ? "Window" : "All windows"}{item.executable && ` · ${item.executable}`}</span></span>
      <span className={item.state === "running" ? "quiet" : "quiet dim"}>{recentState[item.state]}</span>
      <button disabled={disabled || item.state !== "running"} onClick={() => open(item)}
        title={item.state === "ambiguous" ? "Several running targets match. Choose one from the list below." : undefined}>Inspect</button>
      <button className="icon-button" aria-label={`Forget ${item.name}`} title="Forget" onClick={() => forget(item)}><Icon name="close"/></button>
    </div>)}
  </section>;
}

export function TargetPicker({ targets, recent, openRecent, forgetRecent, query, onQuery, choice, onChoice, selectedScope, onScope,
  loading, error, refresh, connect, cancel, pickWindow }: {
  targets: Target[]; recent: RecentTarget[]; openRecent: (item: RecentTarget) => void; forgetRecent: (item: RecentTarget) => void;
  query: string; onQuery: (value: string) => void; choice: string | null;
  onChoice: (key: string) => void; selectedScope: Scope; onScope: (scope: Scope) => void;
  loading: boolean; error: string; refresh: () => void; connect: (key: string) => void; cancel?: () => void;
  pickWindow: ReactNode;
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
      <header className="picker-header"><h1 id="picker-title">Choose a target</h1>
        <div className="tools">{pickWindow}
          <button onClick={refresh} disabled={loading} className="with-icon"><Icon name="refresh"/>Refresh</button>
        </div>
      </header>
      <div className="picker-search">
        <label className="search-field"><Icon name="search"/><input aria-label="Filter targets" autoFocus
          value={query} onChange={event => onQuery(event.target.value)} placeholder="Filter by process, PID, or window title"/></label>
        <div className="segmented" aria-label="Target scope">
          <button aria-pressed={selectedScope === "process"} onClick={() => onScope("process")}>Processes</button>
          <button aria-pressed={selectedScope === "window"} onClick={() => onScope("window")}>Windows</button>
        </div>
      </div>
      {recent.length > 0 && !term && <RecentTargets items={recent} open={openRecent} forget={forgetRecent} disabled={loading}/>}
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
                  disabled={!windows.length || selectedScope === "window"} onClick={() => toggle(target.pid)}><Icon name={open ? "down" : "right"}/></button>
                <span className="app-glyph"><Icon name="app"/></span>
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

export function VirtualRows<T>({ rows, estimate, name, selected, identify, render, choose, onTreeKey, tree, reveal, highlight, hover, scroll, scrollKey,
  header, contentWidth, horizontal, indent }:
  { rows: T[]; estimate: number; name: string; selected: number | null; identify: (row: T) => number;
    render: (row: T, focused: boolean, focus: (id: number) => void) => ReactNode; choose: (id: number) => void;
    onTreeKey?: (key: string, row: T) => number | void; tree?: boolean; reveal?: { id: number; request: number } | null;
    highlight?: (id: number) => void; hover?: (id: number | null) => void;
    scroll?: RefObject<{ tree: number; search: number }>; scrollKey?: "tree" | "search";
    header?: ReactNode; contentWidth?: number; horizontal?: RefObject<number>; indent?: (row: T) => number }) {
  const parent = useRef<HTMLDivElement>(null);
  const lastReveal = useRef(0);
  const [focused, focus] = useState<number | null>(null);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const scrollFrame = useRef(0);
  const headerHeight = header ? 28 : 0;
  const virtual = useVirtualizer({ count: rows.length, getScrollElement: () => parent.current, estimateSize: () => estimate,
    getItemKey: index => identify(rows[index]), initialOffset: () => scrollKey ? scroll?.current[scrollKey] ?? 0 : 0,
    scrollMargin: headerHeight, scrollPaddingStart: headerHeight, overscan: 8 });
  const focusIndex = focused === null ? -1 : rows.findIndex(row => identify(row) === focused);
  const index = focusIndex >= 0 ? focusIndex : rows.findIndex(row => identify(row) === selected);
  function showIndent(row: T) {
    const view = parent.current;
    if (!view || !indent) return;
    const left = indent(row);
    const columns = view.querySelector(".tree-columns");
    const pinned = (columns?.children[1]?.getBoundingClientRect().width ?? 0) + (columns?.children[2]?.getBoundingClientRect().width ?? 0);
    const visibleWidth = view.clientWidth - pinned;
    if (left < view.scrollLeft) view.scrollLeft = Math.max(0, left - 30);
    else if (left + 150 > view.scrollLeft + visibleWidth) view.scrollLeft = left + 150 - visibleWidth;
  }
  useLayoutEffect(() => {
    if (parent.current && horizontal) parent.current.scrollLeft = horizontal.current;
  }, [horizontal]);
  useLayoutEffect(() => {
    if (!reveal || reveal.request === lastReveal.current) return;
    const row = rows.findIndex(row => identify(row) === reveal.id);
    if (row < 0) return;
    lastReveal.current = reveal.request;
    focus(reveal.id);
    virtual.scrollToIndex(row, { align: "auto" });
    showIndent(rows[row]);
    parent.current?.focus({ preventScroll: true });
  }, [identify, reveal, rows, virtual]);
  useLayoutEffect(() => () => { cancelAnimationFrame(scrollFrame.current); hover?.(null); }, [hover]);

  function onKey(event: KeyboardEvent<HTMLDivElement>) {
    if (event.target !== event.currentTarget || rows.length === 0) return;
    const { key } = event;
    if (key === "Enter" || (key === " " && highlight)) {
      event.preventDefault();
      const id = identify(rows[Math.max(0, index)]);
      if (key === " ") highlight?.(id); else choose(id);
      return;
    }
    if (onTreeKey && (key === "ArrowLeft" || key === "ArrowRight") && index >= 0) {
      event.preventDefault();
      const target = onTreeKey(key, rows[index]);
      if (target !== undefined) {
        focus(target);
        const next = rows.findIndex(row => identify(row) === target);
        if (next >= 0) { virtual.scrollToIndex(next, { align: "auto" }); showIndent(rows[next]); }
      }
      return;
    }
    const next = key === "ArrowDown" ? Math.min(index + 1, rows.length - 1) : key === "ArrowUp" ? Math.max(index - 1, 0)
      : key === "Home" ? 0 : key === "End" ? rows.length - 1 : -1;
    if (next < 0) return;
    event.preventDefault();
    if (tree) focus(identify(rows[next])); else choose(identify(rows[next]));
    virtual.scrollToIndex(next, { align: "auto" });
    showIndent(rows[next]);
  }
  const activeShown = index >= 0 && virtual.getVirtualItems().some(item => item.index === index);
  const rowHeight = estimate;
  return <div ref={parent} className={`virtual is-scroll${tree ? " tree-viewport" : ""}`} tabIndex={0} role={tree ? "tree" : "listbox"} aria-label={name}
    aria-activedescendant={activeShown ? `${name}-${identify(rows[index])}` : undefined} onKeyDown={onKey}
    onPointerMove={hover ? event => { pointer.current = { x: event.clientX, y: event.clientY }; } : undefined}
    onPointerLeave={hover ? () => { pointer.current = null; hover(null); } : undefined}
    onScroll={scrollKey ? event => {
      if (scroll) scroll.current[scrollKey] = event.currentTarget.scrollTop;
      if (horizontal) horizontal.current = event.currentTarget.scrollLeft;
      cancelAnimationFrame(scrollFrame.current);
      scrollFrame.current = requestAnimationFrame(() => {
        if (!pointer.current) return;
        const { x, y } = pointer.current;
        const row = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-element]");
        hover?.(row && parent.current?.contains(row) ? Number(row.dataset.element) : null);
      });
    } : undefined}>
    <div style={{ minWidth: contentWidth }}>
      {header}
      <div style={{ height: virtual.getTotalSize(), position: "relative" }}>
        {virtual.getVirtualItems().map(item => <div key={item.key} style={{
          position: "absolute", insetInline: 0, top: item.start - headerHeight, height: rowHeight,
        }}>{render(rows[item.index], item.index === index, focus)}</div>)}
      </div>
    </div>
  </div>;
}

export function Badge({ state }: { state: string }) {
  return <span className={`badge state-${state.toLowerCase().replaceAll(" ", "-")}`}>{state}</span>;
}

export function FreshnessMark({ label }: { label: string }) {
  return <span className="freshness-mark" role="img" aria-label={label} title={label}>*</span>;
}

export function FiltersPopover({ filters, change, kinds, windows, reset, mode, setMode }: {
  filters: Filters; change: (value: Filters) => void; kinds: string[]; windows: ElementRow[]; reset: () => void;
  mode: Preferences["matchMode"]; setMode: (mode: Preferences["matchMode"]) => void;
}) {
  const [typeQuery, setTypeQuery] = useState("");
  const count = Number(filters.field !== "both") + Number(filters.types.length > 0) + Number(filters.windows.length > 0)
    + Number(filters.freshness !== "all") + Number(filters.visibility !== "all") + Number(mode === "exact");
  return <details className="filters"><summary><Icon name="filter"/>Filters{count > 0 && <span className="tracking-count">{count}</span>}</summary>
    <div className="filter-content">
      <label>Match mode<select value={mode} onChange={event => setMode(event.target.value as Preferences["matchMode"])}><option value="fuzzy">Fuzzy</option><option value="exact">Exact</option></select></label>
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
        <option value="all">All</option><option value="on-screen">On-screen</option><option value="off-screen">Off-screen</option><option value="unknown">Unknown</option>
      </select></label>
      <div className="filter-footer"><button onClick={reset}>Clear filters</button>
        <button onClick={event => { (event.currentTarget.closest("details") as HTMLDetailsElement).open = false; }}>Close</button></div>
    </div>
  </details>;
}

export function ElementPanelMenu({ actions }: { actions: Actions }) {
  return <Menu.Root><Menu.Trigger aria-label="Element actions" className="icon-button"><Icon name="more"/></Menu.Trigger>
    <Menu.Portal><Menu.Content className="menu-content" align="end" sideOffset={4}>
      <MenuItems names={["highlight", "reveal", "inspect", "branch", "copyName", "copyAid"]} actions={actions}/>
    </Menu.Content></Menu.Portal>
  </Menu.Root>;
}

export function TreeItem({ row, selected, focused, checked, disabled, context, searching, fullIds, select, toggle, hover, highlight, reveal, onContext, state }: {
  row: TreeRow; selected: boolean; focused: boolean; checked: boolean; disabled: boolean; context: string; searching: boolean;
  fullIds: boolean; select: () => void; toggle: () => void; highlight: () => void; hover: (id: number | null) => void;
  reveal: () => void; onContext: (x: number, y: number) => void; state?: string;
}) {
  const [element] = row.entry;
  const identity = label(element);
  const guides = treeGuides(row.depth);
  return <div role="treeitem" aria-expanded={row.hasChildren ? row.expanded : undefined} aria-selected={selected} aria-checked={checked} aria-level={row.depth + 1}
    aria-label={[identity, element.control_type ?? "Unknown type", state].filter(Boolean).join(", ")} className={`tree-row ${selected ? "active" : ""}`}
    id={`Elements-${element.id}`} data-element={element.id} data-keyboard={focused}
    onPointerEnter={event => { if (event.pointerType !== "touch") hover(element.id); }} onPointerLeave={() => hover(null)}
    onClick={event => { event.currentTarget.closest<HTMLDivElement>(".virtual")?.focus({ preventScroll: true }); select(); }}
    onDoubleClick={row.hasChildren ? toggle : undefined}
    onContextMenu={event => { event.preventDefault(); select(); onContext(event.clientX, event.clientY); }}>
    <div className="tree-identity" style={{ "--indent": `${treeIndent(row.depth)}px` } as CSSProperties}>
      {!searching && row.depth > 0 && <span className="indent-guides" aria-hidden style={{ "--last-step": `${guides.step}px`, "--guide-offset": `${guides.offset}px` } as CSSProperties}>
        <span className="guide-full" style={{ width: guides.full }}/><span className="guide-compact" style={{ width: guides.compact }}/>
      </span>}
      {!searching && (row.hasChildren ? <button tabIndex={-1} className="tree-toggle" aria-label={`${row.expanded ? "Collapse" : "Expand"} ${identity}`}
        onDoubleClick={event => event.stopPropagation()} onClick={event => { event.stopPropagation(); toggle(); }}><Icon name={row.expanded ? "down" : "right"}/></button> : <span className="tree-spacer"/>)}
      <TypeIcon type={element.control_type}/><span className="truncate" title={identity}>{identity}</span>
      {searching && element.automation_id && element.automation_id !== identity && <code className={`tree-context truncate ${fullIds ? "full" : ""}`} title={element.automation_id}>{element.automation_id}</code>}
      {searching && context && <span className="tree-context truncate" title={context}>{context}</span>}
      {state === "Possibly stale" ? <FreshnessMark label={state}/> : state && <span className="tree-freshness quiet">{state}</span>}
    </div>
    <div className="tree-type"><span className="truncate">{element.control_type ?? "Unknown"}</span>{searching && <button className="icon-button" title="Reveal in tree" aria-label={`Reveal ${identity} in tree`}
      onClick={event => { event.stopPropagation(); reveal(); }}><Icon name="reveal"/></button>}</div>
    <label className="check-hit" title={`Highlight ${identity}`} onClick={event => event.stopPropagation()} onDoubleClick={event => event.stopPropagation()}>
      <input tabIndex={-1} type="checkbox" aria-label={`Highlight ${identity}`} checked={checked} disabled={disabled} onChange={event => {
        event.currentTarget.closest<HTMLDivElement>(".virtual")?.focus({ preventScroll: true }); highlight();
      }}/>
    </label>
  </div>;
}

export function DetailPanel({ row, context, state, error, loading, actions, values, updates, setProperty, copy }: {
  row: ElementRow | null; context: string; state?: string; error: string; loading: boolean;
  actions: Actions; values?: WatchValues; updates: WatchUpdate[];
  setProperty: (value: string) => void; copy: (value: string | null) => void;
}) {
  const [tab, setTab] = useState<"properties" | "changes">("properties");
  const regular: [string, string, string | null][] = row ? [
    ["name", "Name", row.name], ["automationid", "AutomationId", row.automation_id], ["controltype", "Control type", row.control_type],
  ] : [];
  const supported = values?.get("supported patterns")?.value?.split(/,\s*/) ?? [];
  const patterns = new Map(supported.map(pattern => [pattern, [] as [string, string][]]));
  const reserved = new Set(["name", "automationid", "controltype", "supported patterns", "availability"]);
  if (values?.has("isoffscreen")) reserved.add("visible");
  for (const [key, field] of values ?? []) {
    if (reserved.has(key)) continue;
    const match = /^(.+?)Pattern(\d*)\.(.+)$/.exec(field.name);
    const group = key === "selected" ? patterns.get("SelectionItem") : match ? patterns.get(match[1] + match[2]) : undefined;
    if (group) group.push([key, match?.[3] ?? "IsSelected"]);
    else regular.push([key, field.name, null]);
  }
  function propertyRow(key: string, name: string, initial: string | null, nested = false) {
    const live = values?.get(key.toLowerCase());
    const value = live === undefined ? initial : live.value;
    const changed = live?.change !== undefined;
    return <div className={`property-row ${nested ? "pattern-field" : ""}`} key={key}>
      <span className="truncate" title={live?.name ?? name}>{name}</span>
      <span className="property-value">
        {changed && live.at && Date.now() - live.at < 950 && <span className="value-flash" key={live.change} aria-hidden/>}
        <button className="value-text mono truncate" title={value ?? "Unavailable"} onFocus={() => setProperty(value ?? "")}
          onClick={() => copy(value)}>{value ?? "Unavailable"}</button>
        {changed && <span className="change-marker" role="img" title={`Changed from ${live.previous ?? "Unavailable"}`} aria-label="Value changed"/>}
      </span>
    </div>;
  }
  return <section className="details-panel" aria-labelledby="details-title">
    <header className="panel-header"><h2 id="details-title">Details{loading && <FreshnessMark label="Reading live properties"/>}</h2><div className="tools">
      <ActionButton action={actions.inspect} className="icon-button"><Icon name="refresh"/></ActionButton><ElementPanelMenu actions={actions}/>
      <button aria-label="Close details" title="Close details" className="icon-button" onClick={actions.details.run}><Icon name="close"/></button>
    </div></header>
    {!row ? <div className="empty detail-empty">Select an element to see its properties.</div> : <>
      <div className="element-identity">
        <span className="identity-icon"><TypeIcon type={row.control_type}/></span>
        <div className="identity-name"><strong className="truncate" title={label(row)}>{label(row)}</strong>
          <div className="element-type"><span>{row.control_type ?? "Unknown type"} · <code>#{row.id}</code></span>
            {state === "Possibly stale" ? <FreshnessMark label={state}/> : state && <Badge state={state}/>}</div>
          {context && <p className="quiet truncate" title={context}>{context}</p>}</div>
      </div>
      <div className="detail-tabs" aria-label="Detail view">
        <button aria-pressed={tab === "properties"} onClick={() => setTab("properties")}>Properties</button>
        <button aria-pressed={tab === "changes"} onClick={() => setTab("changes")}>Recent changes{updates.length > 0 && <span> {updates.reduce((total, update) => total + update.changes.length, 0)}</span>}</button>
      </div>
      {error && <p className="inline-error" role="status">{error}</p>}
      <div className="detail-scroll" key={`${row.id}-${tab}`}>
        {tab === "properties" ? <>
          <div className="property-head"><span>Property</span><span>Value</span></div>
          {regular.map(([key, name, value]) => propertyRow(key, name, value))}
          {values && <><div className="property-head pattern-heading"><strong>Supported patterns</strong>{!patterns.size && <span>None reported</span>}</div>
            {Array.from(patterns, ([name, fields]) => <details className="pattern" key={name}>
              <summary className="property-row"><span className="pattern-name"><Icon name="right"/>{name}</span>
                <span className="quiet">{fields.length ? `${fields.length} ${fields.length === 1 ? "value" : "values"}` : "Supported"}</span></summary>
              {fields.length ? fields.map(([key, label]) => propertyRow(key, label, null, true)) : <p className="pattern-empty quiet">This pattern exposes no readable values.</p>}
            </details>)}</>}
        </> : updates.length ? <ul className="watch-log">{updates.slice().reverse().map((update, index) => <li key={updates.length - index}>
          {update.changes.map(change => <div key={change.field}><strong>{change.field}</strong><span><s>{change.previous ?? "Unavailable"}</s><Icon name="right"/><code>{change.current ?? "Unavailable"}</code></span></div>)}
        </li>)}</ul> : <p className="empty">No watched properties have changed.</p>}
      </div>
    </>}
  </section>;
}

export const sortOptions: [Sort, string][] = [["relevance", "Best match"], ["name", "Name"], ["aid", "AutomationId"], ["type", "Control type"]];

function PickerKeySetting({ value, change }: { value: PickerKey; change: (key: PickerKey) => void }) {
  const [recording, setRecording] = useState(false);
  function record(event: KeyboardEvent<HTMLButtonElement>) {
    if (!recording) return;
    event.preventDefault();
    if (event.key === "Escape") { setRecording(false); return; }
    if (event.repeat || event.nativeEvent.isComposing || event.key === "Unidentified") return;
    // WebView2 reports Windows virtual-key codes in native keydown events.
    const code = event.nativeEvent.keyCode;
    if (code < 8 || code > 254) return;
    const names: Record<string, string> = { Control: "Ctrl", " ": "Space", Meta: "Windows", AltGraph: "Right Alt" };
    const name = names[event.key] ?? (event.key.length === 1 ? event.key.toUpperCase() : event.key);
    change({ code: event.key === "AltGraph" ? 165 : code, label: name });
    setRecording(false);
  }
  return <div className="setting-row"><span>Element picker key</span><div className="tools">
    <button type="button" aria-label={recording ? "Press the element picker key. Escape cancels." : `Change element picker key, currently ${value.label}`}
      onClick={() => setRecording(!recording)} onKeyDown={record} onBlur={() => setRecording(false)}>
      {recording ? "Press a key" : value.label}
    </button>
    <button type="button" className="text-button" disabled={value.code === defaults.pickerKey.code}
      onClick={() => change(defaults.pickerKey)}>Reset</button>
  </div></div>;
}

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
      <section className="setting-group"><h2>General</h2>
        {toggle("restoreWindow", "Restore window size and position")}{toggle("restorePanels", "Restore panel layout")}
        {toggle("confirmDisconnect", "Confirm before disconnecting")}{toggle("restoreTargetPicker", "Remember target picker filters")}
        {toggle("reopenLastTarget", "Reopen the last target on launch")}
      </section>
      <section className="setting-group"><h2>Search</h2>
        {select("matchMode", "Default match mode", [["fuzzy", "Fuzzy"], ["exact", "Exact"]])}
        {select("searchField", "Default search field", [["both", "Name and AutomationId"], ["name", "Name"], ["aid", "AutomationId"]])}
        {select("sort", "Default sort", sortOptions)}{toggle("fullIds", "Show full AutomationIds")}
      </section>
      <section className="setting-group"><h2>Discovery and freshness</h2>
        {toggle("background", "Background discovery")}{toggle("events", "Event-driven refresh")}
        {toggle("reconnect", "Reattach when the target reopens")}
        {select("treeView", "UI Automation tree", [["raw", "Raw view"], ["control", "Control view"]])}
        {number("reconcileMin", "Minimum reconciliation interval (s)", 86400)}
        {number("reconcileMax", "Maximum reconciliation interval (s)", 86400)}
        <p className="quiet section-copy">Raw view includes the broadest exposed hierarchy. Control view focuses on interactive controls. Some virtualized elements appear when the target realizes them.</p>
      </section>
      <section className="setting-group"><h2>Highlighting</h2>
        <PickerKeySetting value={value.pickerKey} change={pickerKey => change({ pickerKey })}/>
        <label className="setting-row"><span>Border color</span><input type="color" value={value.highlightColor}
          onChange={event => change({ highlightColor: event.target.value })}/></label>
        {number("highlightThickness", "Border thickness (px)", 12)}{toggle("highlightLabels", "Show element ID label")}
        {toggle("highlightSelection", "Follow selection")}
        <div className="highlight-preview" aria-label="Highlight preview">
          <span className="hover-preview" style={{ borderWidth: value.highlightThickness }}>Hovered</span>
          <span className="selected-preview" style={{ borderColor: value.highlightColor, borderWidth: value.highlightThickness }}>
            {value.highlightLabels && <span className="preview-label" style={{ backgroundColor: value.highlightColor }}>#17</span>}Checked</span>
        </div>
      </section>
      <section className="setting-group"><h2>Appearance</h2>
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
    <section className="diagnostic-summary" aria-label="Session summary">
      <div><span>Target</span><strong>{target?.name ?? "No target"}</strong></div>
      <div><span>Tree view</span><strong>{treeView === "control" ? "Control" : "Raw"}</strong></div>
      <div><span>Discovery</span><strong>{status?.paused ? "Paused" : status?.connection ?? "Idle"}</strong></div>
      <div><span>Reconciled</span><strong>{timestamp(data?.last_reconciled)}</strong></div>
      <div><span>Events</span><strong>{status?.event_warning ? "Subscription issue" : target ? "See settings" : "Idle"}</strong></div>
    </section>
    <div className="metrics" aria-label="Indexing metrics">{[
      ["Indexed elements", status?.indexed ?? 0], ["Pending jobs", status?.pending ?? 0],
      ["Recent scan", seconds(data?.scan_step.last)], ["Event count", data?.events ?? 0],
    ].map(([name, value]) => <div className="metric" key={name}><span>{name}</span><strong>{value}</strong></div>)}</div>
    <section className="panel event-panel"><header className="panel-header"><h2>Event log</h2><div className="tools">
      <select aria-label="Severity" value={severity} onChange={event => setSeverity(event.target.value)}>
        <option>All</option><option>Error</option><option>Warning</option><option>Info</option>
      </select><div className="search-field"><Icon name="search"/><input aria-label="Search events" value={query} onChange={event => setQuery(event.target.value)} placeholder="Search events"/></div>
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

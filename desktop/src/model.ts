import { invoke } from "@tauri-apps/api/core";

export type Freshness = "Indexed" | "Stale";
export type Scope = "process" | "window";
export type SearchField = "both" | "name" | "aid";
export type Sort = "relevance" | "name" | "aid" | "type";
export type Visibility = "on-screen" | "off-screen" | "unknown";
export type Timestamp = { secs_since_epoch: number; nanos_since_epoch: number };
export type Duration = { secs: number; nanos: number };
export type ElementRow = {
  id: number; parent: number | null; window: number; name: string | null;
  automation_id: string | null; control_type: string | null;
  visibility: Visibility;
  discovered_at: Timestamp; validated_at: Timestamp | null;
};
export type Entry = [ElementRow, Freshness];
export type Target = { key: string; pid: number; name: string; scope: Scope };
export type Status = {
  connection: "Indexing" | "Refreshing" | "Current" | "Waiting" | "Unavailable" | "Detached";
  partial: boolean; indexed: number; pending: number; error: string | null;
  event_warning: boolean; paused: boolean;
};
export type Pulse = { session: number; revision: number; status: Status; last_update: Timestamp | null };
export type Attached = { pulse: Pulse; target: Target };
export type Reattached = Attached & { previous: number };
export type RecentTarget = { index: number; name: string; scope: Scope; executable: string; state: "running" | "missing" | "ambiguous" };
export type Snapshot = Pulse & { rows: Entry[] };
export type Inspection = { element: ElementRow; properties: [string, string][]; patterns: string[] };
export type WatchInfo = { element: number; available: boolean; options: { fields: string[]; interval: Duration }; values: Record<string, string> };
export type WatchUpdate = { element: number; changes: { field: string; previous: string | null; current: string | null }[] };
export type WatchEvent = { session: number; watcher: number; update: WatchUpdate };
export type WatchValues = Map<string, { name: string; value: string | null; previous?: string | null; change?: number; at?: number }>;
export type DiagnosticEvent = { id: number; at: Timestamp; severity: string; area: string; message: string };
export type Diagnostic = {
  events: number; elements_processed: number; log: DiagnosticEvent[];
  last_update: Timestamp | null; last_reconciled: Timestamp | null;
  first_result: Duration | null; initial_coverage: Duration | null;
  scan_step: { last: Duration; count: number }; search: { last: Duration; count: number };
};
export type WindowGeometry = { x: number; y: number; width: number; height: number };
export type PickerKey = { code: number; label: string };
export type PickerMode = "off" | "elements" | "windows";
export type PickerEvent =
  | { kind: "element"; session: number; id: number }
  | { kind: "elementError"; session: number; message: string }
  | { kind: "window"; pulse: Pulse; target: Target }
  | { kind: "windowError"; message: string }
  | { kind: "cancelled" };
export type Preferences = {
  treeView: "raw" | "control"; background: boolean; events: boolean; reconnect: boolean; reopenLastTarget: boolean;
  reconcileMin: number; reconcileMax: number;
  highlightColor: string; highlightThickness: number; highlightLabels: boolean; highlightSelection: boolean;
  elementPicking: boolean;
  pickerKey: PickerKey;
  restoreWindow: boolean; restorePanels: boolean; confirmDisconnect: boolean; restoreTargetPicker: boolean;
  targetQuery: string; targetScope: Scope; matchMode: "fuzzy" | "exact"; searchField: SearchField; sort: Sort;
  fullIds: boolean; theme: "dark" | "light" | "system"; textScale: number; reduceMotion: boolean;
  treeWidth: number; detailsWidth: number; showTree: boolean; showDetails: boolean; geometry: WindowGeometry | null;
};
export const defaults: Preferences = {
  treeView: "raw", background: true, events: true, reconnect: true, reopenLastTarget: false, reconcileMin: 10, reconcileMax: 120,
  highlightColor: "#ffea40", highlightThickness: 3, highlightLabels: false, highlightSelection: true,
  elementPicking: false,
  pickerKey: { code: 17, label: "Ctrl" },
  restoreWindow: true, restorePanels: true, confirmDisconnect: true, restoreTargetPicker: false,
  targetQuery: "", targetScope: "process", matchMode: "fuzzy", searchField: "both", sort: "relevance",
  fullIds: false, theme: "dark", textScale: 100, reduceMotion: false,
  treeWidth: 260, detailsWidth: 380, showTree: true, showDetails: true, geometry: null,
};
export type LiveAction =
  | { kind: "inspect"; id: number; details: boolean }
  | { kind: "refresh" | "unwatch"; id?: number }
  | { kind: "watch"; id: number; fields: string[]; interval?: number }
  | { kind: "watches" };
export type LiveReply =
  | { kind: "inspection"; data: Inspection }
  | { kind: "watching"; data: WatchInfo }
  | { kind: "watches"; data: WatchInfo[] }
  | { kind: "unwatched"; data: number }
  | { kind: "refreshQueued" };

export const api = {
  targets: () => invoke<Target[]>("targets"),
  attach: (key: string) => invoke<Pulse>("attach", { key }),
  recentTargets: () => invoke<RecentTarget[]>("recent_targets"),
  attachRecent: (index: number) => invoke<Attached>("attach_recent", { index }),
  forgetRecent: (index: number) => invoke<void>("forget_recent", { index }),
  detach: () => invoke<void>("detach"),
  configurePicker: (mode: PickerMode, session?: number) => invoke<void>("configure_picker", { mode, session }),
  snapshot: (session: number) => invoke<Snapshot>("snapshot", { session }),
  search: (session: number, text: string, options: SearchOptions) =>
    invoke<{ session: number; ids: number[] }>("search", { session, text, options }),
  act: (session: number, action: LiveAction) =>
    invoke<{ session: number; request: number; result: LiveReply | null }>("act", { session, action }),
  highlights: (session: number, revision: number, selected: number[], hover: number | null) =>
    invoke<void>("set_highlights", { session, revision, selected, hover }),
  diagnostics: (session: number) => invoke<Diagnostic>("diagnostics", { session }),
  preferences: () => invoke<Preferences>("preferences"),
  save: (value: Preferences) => invoke<Pulse | null>("save_preferences", { value }),
};

export function label(row?: ElementRow | null): string {
  return row?.name || row?.automation_id || "Unnamed element";
}

export function seconds(value: Duration | null | undefined): string {
  if (!value) return "—";
  const ms = value.secs * 1000 + value.nanos / 1e6;
  return ms < 1000 ? `${ms.toFixed(1)} ms` : `${(ms / 1000).toFixed(2)} s`;
}

export function timestamp(value: Timestamp | null | undefined): string {
  return value ? new Date(value.secs_since_epoch * 1000 + value.nanos_since_epoch / 1e6).toLocaleString() : "—";
}

export type Filters = {
  field: SearchField; types: string[]; windows: number[];
  freshness: "all" | "current" | "stale" | "unavailable";
  visibility: "all" | Visibility;
};

export type SearchOptions = Pick<Filters, "field" | "types" | "windows"> & {
  freshness: Exclude<Filters["freshness"], "all"> | null;
  visibility: Visibility | null;
  exact: boolean;
  unavailable: number[];
  order: Sort;
};

export const filtersFor = (field: SearchField): Filters =>
  ({ field, types: [], windows: [], freshness: "all", visibility: "all" });

export function arrangeRows(entries: Map<number, Entry>, ranking: readonly number[]): Entry[] {
  const rows: Entry[] = [];
  for (const id of ranking) {
    const entry = entries.get(id);
    if (entry) rows.push(entry);
  }
  return rows;
}

export type TreeRow = { entry: Entry; depth: number; hasChildren: boolean; expanded: boolean };

export function flattenTree(children: Map<number | null, Entry[]>, expanded: Set<number>): TreeRow[] {
  const stack = (children.get(null) ?? []).slice().reverse().map(entry => ({ entry, depth: 0 }));
  const rows: TreeRow[] = [];
  while (stack.length) {
    const { entry, depth } = stack.pop()!;
    const next = children.get(entry[0].id) ?? [];
    const open = expanded.has(entry[0].id);
    rows.push({ entry, depth, hasChildren: next.length > 0 || entry[0].parent === null, expanded: open });
    if (open) for (let index = next.length - 1; index >= 0; index--) stack.push({ entry: next[index], depth: depth + 1 });
  }
  return rows;
}

/** One level of an element's location, used to find it again in a new session. */
export type PathStep = { name: string | null; aid: string | null; type: string | null; nth: number };

const sameKind = (row: ElementRow, step: PathStep) => row.control_type === step.type && row.automation_id === step.aid;

/** The element's location from its window root, or null when it is not indexed. */
export function elementPath(index: Map<number, Entry>, children: Map<number | null, Entry[]>, id: number): PathStep[] | null {
  const path: PathStep[] = [];
  const visited = new Set<number>();
  let row = index.get(id)?.[0];
  if (!row) return null;
  while (row && !visited.has(row.id)) {
    visited.add(row.id);
    const parent: number | null = row.parent !== null && index.has(row.parent) ? row.parent : null;
    const step = { name: row.name, aid: row.automation_id, type: row.control_type, nth: 0 };
    const current = row;
    step.nth = (children.get(parent) ?? []).filter(([other]) => sameKind(other, step) && other.name === step.name)
      .findIndex(([other]) => other.id === current.id);
    path.unshift({ ...step, nth: Math.max(0, step.nth) });
    row = parent === null ? undefined : index.get(parent)?.[0];
  }
  return path;
}

/**
 * Finds the element at `path` in a newly indexed tree. Names must match, except
 * when exactly one sibling has the same control type and AutomationId, which
 * covers windows whose titles changed. Returns null until the path is indexed.
 */
export function findPath(children: Map<number | null, Entry[]>, path: readonly PathStep[]): number | null {
  let parent: number | null = null;
  for (const step of path) {
    const candidates: Entry[] = (children.get(parent) ?? []).filter(([row]) => sameKind(row, step));
    const named: Entry[] = candidates.filter(([row]) => row.name === step.name);
    const match: Entry | undefined = named.length ? named[Math.min(step.nth, named.length - 1)] : candidates.length === 1 ? candidates[0] : undefined;
    if (!match) return null;
    parent = match[0].id;
  }
  return parent;
}

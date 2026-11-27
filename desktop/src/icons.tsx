const shapes = {
  app: "M3 4h14v12H3z M3 7h14", down: "m6 8 4 4 4-4", right: "m8 6 4 4-4 4",
  search: "M13.5 13.5 17 17 M15 9a6 6 0 1 1-12 0 6 6 0 0 1 12 0Z", close: "m6 6 8 8m0-8-8 8",
  filter: "M3 5h14M6 10h8m-5 5h2", refresh: "M16 8a6 6 0 1 0-.5 5m.5-9v4h-4", target: "M3 7V3h4m6 0h4v4m0 6v4h-4m-6 0H3v-4m7-5v4m-2-2h4",
  pickElement: "M3 8V3h5m4 0h5v5M3 12v5h4m1-9 8 4-4 1-1 4-3-9Z",
  activity: "M2 10h4l2-5 4 10 2-5h4", folder: "M2.5 5h6l2 2h7v9h-15Z", file: "M5 2.5h6l4 4V17H5zM11 2.5v4h4M8 11h4m-4 3h4",
  list: "M3 5h2m3 0h9M3 10h2m3 0h9m-14 5h2m3 0h9", button: "M3 6h14v8H3zm4 4h6", edit: "M3 5h14v10H3zm3 3v4", group: "M3 3h5v5H3zm9 0h5v5h-5zm-9 9h5v5H3zm9 0h5v5h-5z",
  check: "m4 10 4 4 8-8", copy: "M6 6h10v10H6zM3 13V3h10", reveal: "M11 3h6v6m0-6-8 8m7 1v5H3V4h5",
  move: "M10 2v16M2 10h16m-5-5 3-3 3 3M7 5l3-3 3 3M7 15l3 3 3-3M5 7l-3 3 3 3m10-6 3 3-3 3",
  eye: "M2 10s3-5 8-5 8 5 8 5-3 5-8 5-8-5-8-5Zm10 0a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z",
  panel: "M3 3h14v14H3zm9 0v14", plus: "M10 4v12M4 10h12", info: "M10 9v5m0-8v1m7 3a7 7 0 1 1-14 0 7 7 0 0 1 14 0Z",
  more: "M4 10h.5M9.75 10h.5M15.5 10h.5",
  pause: "M7 4v12m6-12v12", play: "M6 4l9 6-9 6z",
} satisfies Record<string, string>;

export function Icon({ name }: { name: keyof typeof shapes }) {
  return <svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.45" strokeLinecap="round" strokeLinejoin="round"><path d={shapes[name]}/></svg>;
}

export function TypeIcon({ type }: { type: string | null }) {
  const icons: Record<string, keyof typeof shapes> = { Window: "app", ToolBar: "panel", Button: "button", Edit: "edit", Pane: "panel", Group: "group", List: "list", TreeItem: "folder", ListItem: "file" };
  return <Icon name={icons[type ?? ""] ?? "group"}/>;
}

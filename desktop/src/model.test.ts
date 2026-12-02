import { describe, expect, it } from "vitest";
import { arrangeRows, elementPath, findPath, flattenTree, type ElementRow, type Entry } from "./model";
import { treeGuides, treeIndent, treeMinWidth } from "./tree-layout";

function row(id: number, parent: number | null, name: string, control_type = "Button"): ElementRow {
  return { id, parent, window: 1, name, control_type, automation_id: null,
    visibility: "unknown",
    discovered_at: { secs_since_epoch: 0, nanos_since_epoch: 0 }, validated_at: null };
}

describe("indexed inspector views", () => {
  it("preserves the indexed ranking and skips IDs missing from the current snapshot", () => {
    const entries = new Map<number, Entry>([
      [1, [row(1, null, "Editor", "Window"), "Indexed"]],
      [2, [row(2, 1, "Save"), "Indexed"]],
      [3, [row(3, 1, "Cancel"), "Stale"]],
      [4, [row(4, 1, "Apply"), "Indexed"]],
    ]);
    const ranking = [4, 2, 3, 1];
    expect(arrangeRows(entries, ranking).map(entry => entry[0].id)).toEqual(ranking);
    expect(arrangeRows(entries, [3, 5, 2, 4]).map(entry => entry[0].id)).toEqual([3, 2, 4]);
  });
  it("projects only expanded branches without changing element identities", () => {
    const root: Entry = [row(1, null, "Editor", "Window"), "Indexed"];
    const first: Entry = [row(2, 1, "Save"), "Indexed"];
    const second: Entry = [row(3, 2, "Icon"), "Stale"];
    const branches = new Map<number | null, Entry[]>([[null, [root]], [1, [first]], [2, [second]]]);
    expect(flattenTree(branches, new Set([1])).map(item => [item.entry[0].id, item.depth])).toEqual([[1, 0], [2, 1]]);
    expect(flattenTree(branches, new Set([1, 2])).map(item => [item.entry[0].id, item.depth])).toEqual([[1, 0], [2, 1], [3, 2]]);
  });

  it("keeps indenting deep rows and reserves horizontal space for their labels", () => {
    const deep = { entry: [row(2, 1, "Save"), "Indexed"] as Entry, depth: 120, expanded: false, hasChildren: false };
    expect(treeIndent(13) - treeIndent(12)).toBe(7);
    expect(treeIndent(120) - treeIndent(119)).toBe(7);
    const guides = treeGuides(deep.depth);
    expect(guides.offset + guides.full + guides.compact).toBe(treeIndent(deep.depth));
    expect(guides.compact).toBe(7 * guides.step);
    expect(treeMinWidth([deep]) - treeMinWidth([{ ...deep, depth: 0 }])).toBe(treeIndent(deep.depth));
  });
});

function tree(rows: ElementRow[]) {
  const index = new Map<number, Entry>(rows.map(item => [item.id, [item, "Indexed"]]));
  const children = new Map<number | null, Entry[]>();
  for (const entry of index.values()) {
    const parent = entry[0].parent !== null && index.has(entry[0].parent) ? entry[0].parent : null;
    children.set(parent, [...children.get(parent) ?? [], entry]);
  }
  return { index, children };
}

describe("restoring elements after reattaching", () => {
  const before = tree([
    row(1, null, "notes.txt - Notepad", "Window"),
    row(2, 1, "OK"), row(3, 1, "OK"), row(4, 1, "Cancel"),
  ]);

  it("finds the same element in a new session whose window title changed", () => {
    const after = tree([
      row(10, null, "Untitled - Notepad", "Window"),
      row(11, 10, "Cancel"), row(12, 10, "OK"), row(13, 10, "OK"),
    ]);
    expect(findPath(after.children, elementPath(before.index, before.children, 3)!)).toBe(13);
    expect(findPath(after.children, elementPath(before.index, before.children, 4)!)).toBe(11);
    expect(findPath(after.children, elementPath(before.index, before.children, 1)!)).toBe(10);
  });

  it("waits while the element is not indexed and refuses ambiguous renamed matches", () => {
    const path = elementPath(before.index, before.children, 2)!;
    expect(findPath(tree([row(10, null, "Untitled - Notepad", "Window")]).children, path)).toBeNull();
    const twoWindows = tree([row(10, null, "a", "Window"), row(20, null, "b", "Window"), row(11, 10, "OK")]);
    expect(findPath(twoWindows.children, path)).toBeNull();
    expect(elementPath(before.index, before.children, 99)).toBeNull();
  });
});

import { describe, expect, it } from "vitest";
import { arrangeRows, filtersFor, flattenTree, type ElementRow, type Entry } from "./model";
import { treeGuides, treeIndent, treeMinWidth } from "./tree-layout";

function row(id: number, parent: number | null, name: string, control_type = "Button"): ElementRow {
  return { id, parent, window: 1, name, control_type, automation_id: null,
    discovered_at: { secs_since_epoch: 0, nanos_since_epoch: 0 }, validated_at: null };
}

describe("indexed inspector views", () => {
  it("keeps ranking and applies type, freshness, window, and known visibility together", () => {
    const entries = new Map<number, Entry>([
      [1, [row(1, null, "Editor", "Window"), "Indexed"]],
      [2, [row(2, 1, "Save"), "Indexed"]],
      [3, [row(3, 1, "Cancel"), "Stale"]],
      [4, [row(4, 1, "Apply"), "Indexed"]],
    ]);
    const visible = new Map([[2, true], [4, false]]);
    const ranking = [4, 2, 3, 1];
    expect(arrangeRows(entries, ranking, filtersFor("both"), "relevance", visible, new Set()).map(entry => entry[0].id)).toEqual(ranking);
    expect(arrangeRows(entries, ranking, { ...filtersFor("both"), types: ["Button"], windows: [1], freshness: "current", visibility: "visible" },
      "relevance", visible, new Set()).map(entry => entry[0].id)).toEqual([2]);
    expect(arrangeRows(entries, ranking, { ...filtersFor("both"), freshness: "unavailable" }, "name", visible, new Set([3]))
      .map(entry => entry[0].id)).toEqual([3]);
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

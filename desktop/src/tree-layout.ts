import type { TreeRow } from "./model";

const fullLevels = 6;
const fullStep = 14;
const compactStep = 7;
const visibleGuideLevels = 7;

export function treeIndent(depth: number) {
  return Math.min(depth, fullLevels) * fullStep + Math.max(0, depth - fullLevels) * compactStep;
}

export function treeGuides(depth: number) {
  const first = Math.max(0, depth - visibleGuideLevels);
  const offset = treeIndent(first);
  const full = Math.max(0, Math.min(depth, fullLevels) - first) * fullStep;
  return { offset, full, compact: treeIndent(depth) - offset - full, step: depth > fullLevels ? compactStep : fullStep };
}

export function treeMinWidth(rows: TreeRow[]) {
  let depth = 0;
  for (const row of rows) depth = Math.max(depth, row.depth);
  return treeIndent(depth) + 420;
}

import type { Boundary, EditingNode, NodeRef } from "./editing.ts";

export const setLiveBoundaries = Symbol("setLiveBoundaries");

export interface TrackedRange {
  readonly startContainer: NodeRef;
  readonly startOffset: number;
  readonly endContainer: NodeRef;
  readonly endOffset: number;
  [setLiveBoundaries](start: Boundary, end: Boundary): void;
}

interface RangeReference {
  range: WeakRef<TrackedRange>;
  containers: WeakRef<EditingNode>[];
}

const references = new WeakMap<TrackedRange, RangeReference>();
const byContainer = new WeakMap<EditingNode, Set<RangeReference>>();
// Count indexed range references, including those below each node. Removing an unrelated
// subtree stays constant-time without walking that subtree or settling its child lists.
const rangeCounts = new WeakMap<EditingNode, number>();

function addCount(node: NodeRef, delta: number) {
  for (let n = node; n; n = n.parent) {
    const count = (rangeCounts.get(n) ?? 0) + delta;
    if (count) rangeCounts.set(n, count);
    else rangeCounts.delete(n);
  }
}

function unregister(node: EditingNode, reference: RangeReference) {
  const set = byContainer.get(node);
  if (!set?.delete(reference)) return;
  addCount(node, -1);
  if (!set.size) byContainer.delete(node);
}

const collected = new FinalizationRegistry<RangeReference>((reference) => {
  for (const weak of reference.containers) {
    const node = weak.deref();
    if (node) unregister(node, reference);
  }
});

/** Update the index only when a boundary changes containers. Unused ranges and their nodes can be collected. */
export function trackRange(range: TrackedRange, oldStart: NodeRef, oldEnd: NodeRef) {
  const { startContainer: start, endContainer: end } = range;
  if (start === oldStart && end === oldEnd) return;
  let reference = references.get(range);
  if (!reference) {
    reference = { range: new WeakRef(range), containers: [] };
    references.set(range, reference);
    collected.register(range, reference);
  }

  for (const weak of reference.containers) {
    const node = weak.deref();
    if (node && node !== start && node !== end) unregister(node, reference);
  }
  const nodes = end && end !== start ? [start, end] : [start];
  reference.containers = [];
  for (const node of nodes) {
    if (!node) continue;
    let set = byContainer.get(node);
    if (!set) byContainer.set(node, set = new Set());
    if (!set.has(reference)) {
      set.add(reference);
      addCount(node, 1);
    }
    reference.containers.push(new WeakRef(node));
  }
}

/** Attaching a subtree may bring ranges created while it was detached. */
export function attachRangeSubtree(parent: EditingNode, child: EditingNode) {
  const count = rangeCounts.get(child);
  if (count) addCount(parent, count);
}

export function detachRangeSubtree(parent: EditingNode, child: EditingNode) {
  // A collected range can still be indexed until its finalizer runs.
  const count = rangeCounts.get(child);
  if (count) addCount(parent, -count);
}

export function hasRangesAt(node: EditingNode) {
  return byContainer.has(node);
}

export function hasRangesIn(node: EditingNode) {
  return rangeCounts.has(node);
}

export function* rangesAt(node: EditingNode) {
  for (const reference of byContainer.get(node) ?? []) {
    const range = reference.range.deref();
    if (range) yield range;
  }
}

export function rangesIn(node: EditingNode, result: Set<TrackedRange>) {
  const pending = [node];
  for (let next = pending.pop(); next; next = pending.pop()) {
    if (!hasRangesIn(next)) continue;
    for (const range of rangesAt(next)) result.add(range);
    for (const child of next.kids ?? []) if (hasRangesIn(child)) pending.push(child);
  }
}

export type BoundaryUpdate = (node: NodeRef, offset: number) => Boundary | null;

export function adjustRange(range: TrackedRange, move: BoundaryUpdate) {
  const { startContainer, startOffset, endContainer, endOffset } = range;
  const start = move(startContainer, startOffset);
  const end = move(endContainer, endOffset);
  if (start || end) range[setLiveBoundaries](start ?? [startContainer, startOffset], end ?? [endContainer, endOffset]);
}

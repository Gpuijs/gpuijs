import type { LayoutRect } from "../protocol/messages.ts";
import type { HostElement } from "./host-node.ts";

type Rect = Partial<LayoutRect>;
type ScrollOffset = readonly [left: number, top: number];
type ScrollSample = readonly [node: HostElement, x: number, y: number];

interface ScrollReport {
  left: number;
  top: number;
  frame?: number;
  dx: number;
  dy: number;
}

const scrollReports = new WeakMap<HostElement, ScrollReport>();
const snapshots = new WeakMap<object, { frame?: number; scrolls: ScrollSample[] }>();

export function domRectList<RectValue>(rects: RectValue[]) {
  return Object.assign(rects, { item: (index: number) => rects[index >>> 0] ?? null });
}

export function reportScroll(node: HostElement, [left, top]: ScrollOffset, init?: boolean, frame?: number) {
  const last = scrollReports.get(node);
  if (last?.frame != null && frame != null && frame < last.frame) return false;
  const beforeLeft = last?.left ?? node.scrolled?.[0] ?? left;
  const beforeTop = last?.top ?? node.scrolled?.[1] ?? top;
  scrollReports.set(node, {
    left,
    top,
    frame,
    dx: (last?.dx ?? 0) + (init ? 0 : left - beforeLeft),
    dy: (last?.dy ?? 0) + (init ? 0 : top - beforeTop),
  });
  // `document.scrollingElement` inherits the root's offset array.
  const offset = node.scrolled ??= [0, 0];
  offset[0] = left;
  offset[1] = top;
  return true;
}

export function reportLayoutRect(node: HostElement, rect: Rect, instance: (id: number) => HostElement | undefined) {
  const frame = rect.layoutFrame;
  const previous = snapshots.get(node)?.frame;
  if (frame != null && previous != null && frame < previous) return false;

  const scrolls: ScrollSample[] = [];
  if (rect.scrollAncestors) {
    for (const [id, x, y] of rect.scrollAncestors) {
      const ancestor = instance(id);
      if (ancestor) scrolls.push([ancestor, x, y]);
    }
  } else if (rect.hasBox !== false) {
    // Older hosts send window coordinates without a scroll snapshot.
    for (let ancestor = node.parent; ancestor; ancestor = ancestor.parent) {
      const offset = scrollReports.get(ancestor);
      scrolls.push([ancestor, offset?.dx ?? 0, offset?.dy ?? 0]);
    }
  }
  snapshots.set(node, { frame, scrolls });
  node.rect = rect;
  return true;
}

export function layoutRect<R extends Rect>(node: { rect?: R | null }): R | undefined {
  const rect = node.rect;
  if (rect?.hasBox === false) return undefined;
  if (rect?.x == null || rect.y == null) return rect ?? undefined;
  const snapshot = snapshots.get(node);
  if (!snapshot) return rect;

  let dx = 0;
  let dy = 0;
  for (const [ancestor, x, y] of snapshot.scrolls) {
    const scroll = scrollReports.get(ancestor);
    if (!scroll) continue;
    if (snapshot.frame == null) {
      dx += scroll.dx - x;
      dy += scroll.dy - y;
    } else if (scroll.frame != null && scroll.frame > snapshot.frame) {
      dx += scroll.left - x;
      dy += scroll.top - y;
    }
  }
  return dx || dy ? { ...rect, x: rect.x - dx, y: rect.y - dy } : rect;
}

export function forgetLayoutRect(node: HostElement) {
  snapshots.delete(node);
  scrollReports.delete(node);
  delete node.rect;
  delete node.scrolled;
}

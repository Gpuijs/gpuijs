import type { LayoutRect, ViewportAxes } from "../protocol/messages.ts";
import type { HostElement } from "./host-node.ts";

type Rect = Partial<LayoutRect>;
type ScrollOffset = readonly [left: number, top: number];
type ScrollSample = readonly [node: HostElement, x: number, y: number, axes?: ViewportAxes];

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
    for (const [id, x, y, axes] of rect.scrollAncestors) {
      const ancestor = instance(id);
      if (ancestor) scrolls.push([ancestor, x, y, axes]);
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

function scrollDelta(node: object, viewport: boolean): ScrollOffset {
  const snapshot = snapshots.get(node);
  let dx = 0;
  let dy = 0;
  if (!snapshot) return [dx, dy];
  const frame = snapshot.frame;
  for (const [ancestor, x, y, axes] of snapshot.scrolls) {
    const scroll = scrollReports.get(ancestor);
    if (!scroll) continue;
    if (frame != null && (scroll.frame == null || scroll.frame <= frame)) continue;
    const left = (frame == null ? scroll.dx : scroll.left) - x;
    const top = (frame == null ? scroll.dy : scroll.top) - y;
    if (viewport && axes) {
      // A scroll moves descendant transform origins with the content. Only the transforms
      // at and above the scroller apply to its delta.
      const [[a, b], [c, d]] = axes;
      dx += a * left + b * top;
      dy += c * left + d * top;
    } else {
      dx += left;
      dy += top;
    }
  }
  return [dx, dy];
}

function translateRect<R extends Rect>(node: object, rect: R, viewport: boolean): R {
  if (rect.x == null || rect.y == null) return rect;
  const [dx, dy] = scrollDelta(node, viewport);
  return dx || dy ? { ...rect, x: rect.x - dx, y: rect.y - dy } : rect;
}

export function layoutRect<R extends Rect>(node: { rect?: R | null }): R | undefined {
  const rect = node.rect;
  if (!rect || rect.hasBox === false) return undefined;
  return translateRect(node, rect, false);
}

// An optional sub-box (SVG geometry, or a clipping ancestor's padding box) is in the
// original layout snapshot's coordinates, before transforms and newer scroll reports.
export function viewportRect(node: { rect?: Rect | null }, rect = node.rect) {
  if (!rect || node.rect?.hasBox === false) return undefined;
  const matrix = node.rect?.viewportTransform;
  const { x = 0, y = 0, width = 0, height = 0 } = rect;
  if (!matrix) return translateRect(node, { x, y, width, height }, false);
  const [a, b, c, d, tx, ty] = matrix;
  const [ax, bx, cy, dy] = [a * width, b * height, c * width, d * height];
  return translateRect(node, {
    x: a * x + b * y + tx + Math.min(0, ax) + Math.min(0, bx),
    y: c * x + d * y + ty + Math.min(0, cy) + Math.min(0, dy),
    width: Math.abs(ax) + Math.abs(bx),
    height: Math.abs(cy) + Math.abs(dy),
  }, true);
}

/** Returns a pointer's location in the original layout snapshot's coordinates. */
export function viewportToLayout(node: { rect?: Rect | null }, x: number, y: number) {
  const matrix = node.rect?.viewportTransform;
  const [dx, dy] = scrollDelta(node, Boolean(matrix));
  if (!matrix) return [x + dx, y + dy] as const;
  const [a, b, c, d, tx, ty] = matrix;
  const det = a * d - b * c;
  if (!det) return null;
  const left = x + dx - tx;
  const top = y + dy - ty;
  return [(d * left - b * top) / det, (a * top - c * left) / det] as const;
}

export function forgetLayoutRect(node: HostElement) {
  snapshots.delete(node);
  scrollReports.delete(node);
  delete node.rect;
  delete node.scrolled;
}

import type { HostElement } from "./host-node.ts";
import type { LayoutRect } from "../protocol/messages.ts";
import type { StyleDecl } from "./style.ts";

export interface OffsetBox {
  parent: HostElement | null;
  hasBox: boolean;
  zoom: number;
}

const noBox: OffsetBox = { parent: null, hasBox: false, zoom: 1 };
const inline = (node: HostElement, property: keyof StyleDecl) =>
  node.styleWrites?.[property] ?? (node.props.style as StyleDecl | undefined)?.[property];

export function offsetBox(node: HostElement): OffsetBox {
  if (!node.isConnected) return noBox;
  if (node.hid != null) {
    const result = node.dom.inspectOffset?.(node.hid);
    if (result) return result;
  }
  // Inline fallback for a standalone renderer or an older native host.
  if (["none", "contents"].includes(String(inline(node, "display")))) return noBox;
  const fixed = inline(node, "position") === "fixed";
  let parent = null;
  for (let ancestor = node.parent; ancestor; ancestor = ancestor.parent) {
    if (inline(ancestor, "display") === "none") return noBox;
    if (parent || node.tag === "html" || node.tag === "body" || inline(ancestor, "display") === "contents") continue;
    const transform = inline(ancestor, "transform");
    const position = inline(ancestor, "position");
    if ((transform && transform !== "none") || (!fixed && (ancestor.tag === "body" || (position && position !== "static")))) {
      parent = ancestor;
    }
  }
  return { parent, hasBox: true, zoom: 1 };
}

function unscrolled(rect: Partial<LayoutRect> | undefined, axis: "x" | "y"): number {
  let position = rect?.[axis] ?? 0;
  const index = axis === "x" ? 1 : 2;
  for (const ancestor of rect?.scrollAncestors ?? []) position += ancestor[index];
  return position;
}

export function offsetPosition(node: HostElement, axis: "x" | "y"): number {
  const { parent, hasBox, zoom } = offsetBox(node);
  if (!hasBox) return 0;
  node.laidOut();
  if (!node.rect) return 0;
  const start = unscrolled(node.rect, axis);
  if (!parent) return Math.round(start / zoom);
  parent.laidOut();
  const edge = (parent.rect?.layoutBorder ?? parent.rect?.border)?.[axis === "x" ? 3 : 0] ?? 0;
  return Math.round((start - unscrolled(parent.rect, axis) - edge) / zoom);
}

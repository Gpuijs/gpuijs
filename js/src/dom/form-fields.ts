import type { Props } from "./props.ts";

interface Control {
  tag?: string;
  props?: Props;
  getAttribute?(name: string): string | null;
}

interface ControlTree<Node> {
  tag?: string;
  svg?: boolean;
  parent?: Node | null;
  kids?: readonly Node[];
  getAttribute(name: string): string | null;
}

export function disabledForForm<Node extends ControlTree<Node>>(control: Node): boolean {
  if (control.getAttribute("disabled") !== null) return true;
  let branch = control;
  for (let parent = control.parent; parent; parent = parent.parent) {
    if (parent.tag === "fieldset" && parent.getAttribute("disabled") !== null) {
      const legend = parent.kids?.find((child) => child.tag === "legend");
      if (branch !== legend) return true;
    }
    branch = parent;
  }
  return false;
}

export function optionDisabled<Node extends ControlTree<Node>>(option: Node): boolean {
  if (option.getAttribute("disabled") !== null) return true;
  for (let parent = option.parent; parent; parent = parent.parent) {
    switch (parent.tag) {
      case "select": case "datalist": case "hr": case "option": return false;
      case "optgroup": return parent.getAttribute("disabled") !== null;
    }
  }
  return false;
}

function nearestSelect<Node extends ControlTree<Node>>(node: Node): Node | undefined {
  let inGroup = false;
  for (let parent = node.parent; parent; parent = parent.parent) {
    switch (parent.tag) {
      case "select": return parent;
      case "datalist": case "hr": case "option": case "selectedcontent": return;
      case "optgroup":
        if (inGroup) return;
        inGroup = true;
        break;
    }
  }
}

/** Whether an HTML element participates in :disabled and :enabled, and its current state. */
export function disabledState<Node extends ControlTree<Node>>(node: Node): boolean | undefined {
  if (node.svg) return;
  switch (node.tag) {
    case "button": case "input": case "select": case "textarea": case "fieldset":
      return disabledForForm(node);
    case "optgroup": case "option": {
      const disabled = node.tag === "option" ? optionDisabled(node) : node.getAttribute("disabled") !== null;
      const select = nearestSelect(node);
      return disabled || (select !== undefined && disabledForForm(select));
    }
  }
}

/** A click inside a control can come from its rendered label or icon. Fieldsets themselves
 * never block clicks on their other contents, including controls in the first legend. */
export function disabledClickTarget<Node extends ControlTree<Node>>(node: Node): boolean {
  for (let element: Node | null | undefined = node; element; element = element.parent) {
    switch (element.tag) {
      case "button": case "input": case "select": case "textarea": case "option":
        return disabledState(element) === true;
    }
  }
  return false;
}

// Text selection (`selectionStart`/`setSelectionRange()`/…) and range-value sanitization,
// shared by the control accessors on `HostNode` below. Offsets are JS string (UTF-16) units,
// as the DOM's are; the host converts to and from its byte offsets.
export function inputTypeOf(n: Control) {
  // HTML input types are ASCII case-insensitive (`type="Range"` is a slider); the host
  // trims too, so normalize the same way everywhere a type is checked.
  return String(n.props?.type ?? n.getAttribute?.("type") ?? "text").trim().toLowerCase();
}
const SELECTION_TYPES = new Set(["text", "search", "url", "tel", "password"]);
export function selectionSupported(n: Control) {
  return n.tag === "textarea" || (n.tag === "input" && SELECTION_TYPES.has(inputTypeOf(n)));
}
export const isRangeInput = (n: Control) => n.tag === "input" && inputTypeOf(n) === "range";
export function rangeSpecOf(n: Control) {
  const num = (k: string, d: number) => {
    const raw = n.props?.[k] ?? n.getAttribute?.(k);
    if (raw == null || raw === "") return d;
    const v = Number(raw);
    return Number.isFinite(v) ? v : d;
  };
  const min = num("min", 0);
  let max = num("max", 100);
  if (max < min) max = min;
  const stepRaw = n.props?.step ?? n.getAttribute?.("step");
  const step = stepRaw != null && String(stepRaw).trim().toLowerCase() === "any" ? null : Number.isFinite(Number(stepRaw)) && Number(stepRaw) > 0 ? Number(stepRaw) : 1;
  return { min, max, step };
}
export function sanitizeRange(n: Control, raw: unknown) {
  const { min, max, step } = rangeSpecOf(n);
  const text = raw == null ? "" : String(raw).trim();
  let v = text === "" ? NaN : Number(text);
  if (!Number.isFinite(v)) v = (min + max) / 2;
  v = Math.min(max, Math.max(min, v));
  // The limits themselves are always allowed (see the host's sanitization).
  if (step != null && v !== min && v !== max) v = Math.min(max, Math.max(min, min + Math.round((v - min) / step) * step));
  const r = Math.round(v * 1e10) / 1e10;
  return String(Object.is(r, -0) ? 0 : r);
}
export function clampSelectionIndex(v: unknown, len: number) {
  const n = Number(v);
  if (Number.isNaN(n)) return 0;
  const t = Math.trunc(n);
  return t < 0 || t > len ? len : t;
}
export const checkable = (n: Control) => n.tag === "input" && (inputTypeOf(n) === "checkbox" || inputTypeOf(n) === "radio");
// A boolean prop or attribute is on: React's `true`, or a script's `disabled=""`.
export const on = (v: unknown) => v === "" || Boolean(v);

// Whether an element is a drag source: `draggable="true"` (or `""`), as a React prop
// (`draggable` / `draggable={true}`) or a script's attribute write. Pure JS: the
// attribute reaches the host only so `[draggable]` selectors match.
export function isDraggableNode(n?: Control | null) {
  const v = n?.props?.draggable ?? n?.getAttribute?.("draggable");
  return v === true || v === "" || String(v).toLowerCase() === "true";
}

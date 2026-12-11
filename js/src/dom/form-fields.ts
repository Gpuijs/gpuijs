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
export const isFileInput = (n: Control) => n.tag === "input" && inputTypeOf(n) === "file";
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
// HTML's floating-point number syntax as Chrome applies it to `input type=number` values:
// no leading plus or whitespace; `4.` is invalid, though `4.e2` is accepted.
const NUMBER_VALUE = /^-?(?:(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?|\d+\.[eE][+-]?\d+)$/;
/** A scripted number-input value write: invalid input becomes the empty string, while valid
 * input keeps its exact spelling (`04`, `4.0` and `1e2` don't canonicalize). */
export function sanitizeNumberValue(raw: unknown) {
  const text = String(raw);
  return NUMBER_VALUE.test(text) ? text : "";
}

/** The value a number input reads while text is visible in it. Unlike a scripted write, a
 * trailing decimal point reads as the integer before it (`1.` reads `1`); incomplete signs or
 * exponents read empty. */
export function numberValueForReading(raw: unknown) {
  const text = String(raw);
  if (NUMBER_VALUE.test(text)) return text;
  if (/^-?\d+\.$/.test(text)) return text.slice(0, -1);
  return "";
}

/** Whether visible number text can't be converted to a number at all (`1e` or `1e-`). */
export function numberBadInput(raw: unknown) {
  const text = String(raw);
  return text !== "" && numberValueForReading(text) === "";
}

export function stepSpecOf(n: Control) {
  const range = isRangeInput(n);
  const num = (k: string, d: number) => {
    const raw = n.props?.[k] ?? n.getAttribute?.(k);
    if (raw == null || raw === "") return d;
    const v = Number(raw);
    return Number.isFinite(v) ? v : d;
  };
  const min = num("min", range ? 0 : -Infinity);
  let max = num("max", range ? 100 : Infinity);
  if (max < min) max = min;
  const stepRaw = n.props?.step ?? n.getAttribute?.("step");
  const step = stepRaw != null && String(stepRaw).trim().toLowerCase() === "any" ? null : Number.isFinite(Number(stepRaw)) && Number(stepRaw) > 0 ? Number(stepRaw) : 1;
  return { min, max, step };
}

/** `v` floored/ceiled to an integer except when float arithmetic put it just off one. */
const stepIndex = (v: number, round: (v: number) => number) => {
  const near = Math.round(v);
  return Math.abs(v - near) < 1e-9 ? near : round(v);
};

/** An input step as HTML applies it. A value off the step lattice first snaps in the step's
 * direction and consumes one step; the lattice ends clamp the result. The guard uses the
 * count left after that snap, matching browsers' odd but observable out-of-range cases. */
export function steppedInputValue(n: Control, raw: unknown, count: number) {
  const { min, max, step } = stepSpecOf(n);
  const text = raw == null ? "" : String(raw).trim();
  const parsed = text === "" ? NaN : Number(text);
  const current = Number.isFinite(parsed) ? parsed : 0;
  if (count === 0) return text;
  if (step == null) {
    const v = Math.min(max, Math.max(min, current + count));
    const r = Math.round(v * 1e10) / 1e10;
    return String(Object.is(r, -0) ? 0 : r);
  }
  const base = Number.isFinite(min) ? min : 0;
  const q = (current - base) / step;
  const integral = stepIndex(q, Math.round);
  let v = current;
  let remaining = count;
  if (Math.abs(q - integral) >= 1e-9) {
    if (remaining < 0) {
      v = base + stepIndex(q, Math.floor) * step;
      remaining += 1;
    } else {
      v = base + stepIndex(q, Math.ceil) * step;
      remaining -= 1;
    }
  }
  v += step * remaining;
  if (Number.isFinite(max) && v > max) v = base + Math.floor((max - base) / step) * step;
  if (Number.isFinite(min) && v < min) v = base + Math.ceil((min - base) / step) * step;
  if (Number.isFinite(parsed) && ((remaining < 0 && current < v) || (remaining > 0 && current > v))) return text;
  v = Math.min(max, Math.max(min, v));
  const r = Math.round(v * 1e10) / 1e10;
  return String(Object.is(r, -0) ? 0 : r);
}

export function sanitizeRange(n: Control, raw: unknown) {
  const { min, max, step } = rangeSpecOf(n);
  const text = raw == null ? "" : String(raw).trim();
  let v = text === "" ? NaN : Number(text);
  if (!Number.isFinite(v)) v = (min + max) / 2;
  v = Math.min(max, Math.max(min, v));
  if (step != null) {
    v = min + Math.round((v - min) / step) * step;
    // An off-lattice maximum is not an allowed value either: past its end the value falls
    // back to the last lattice point inside the range (`min=0 max=10 step=3` gives 9).
    if (v > max) v = min + Math.floor((max - min) / step) * step;
    if (v < min) v = min;
  }
  const r = Math.round(v * 1e10) / 1e10;
  return String(Object.is(r, -0) ? 0 : r);
}

const DAY_MS = 86_400_000;
const DATE_VALUE = /^(\d{4,})-(\d{2})-(\d{2})$/;
const utcDateMs = (year: number, month: number, day: number) => {
  // Date.UTC maps years 0..99 onto 1900..1999; setting the year after construction doesn't.
  const date = new Date(Date.UTC(2000, month - 1, day));
  date.setUTCFullYear(year);
  return date.getTime();
};

/** Milliseconds at UTC midnight for a valid HTML date string, or null. */
export function parseDateValue(raw: unknown) {
  const match = DATE_VALUE.exec(String(raw));
  if (!match) return null;
  const [, y, m, d] = match;
  const [year, month, day] = [Number(y), Number(m), Number(d)];
  const ms = utcDateMs(year, month, day);
  if (!Number.isFinite(ms) || Math.abs(ms) > 8_640_000_000_000_000) return null;
  const date = new Date(ms);
  return date.getUTCFullYear() === year && date.getUTCMonth() === month - 1 && date.getUTCDate() === day ? ms : null;
}

/** The HTML date string at a UTC timestamp, floored to its day as HTML date conversion is. */
export function formatDateValue(ms: number) {
  const rounded = Math.floor(ms / DAY_MS) * DAY_MS;
  if (!Number.isFinite(rounded) || Math.abs(rounded) > 8_640_000_000_000_000) return "";
  const date = new Date(rounded);
  const year = String(date.getUTCFullYear()).padStart(4, "0");
  const month = String(date.getUTCMonth() + 1).padStart(2, "0");
  const day = String(date.getUTCDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

/** A date input's scripted/default value: a valid `yyyy-mm-dd` date, anything else empty. */
export function sanitizeDateValue(raw: unknown) {
  const ms = parseDateValue(raw);
  return ms == null ? "" : formatDateValue(ms);
}
export const isDateInput = (n: Control) => n.tag === "input" && inputTypeOf(n) === "date";

function dateSpecOf(n: Control) {
  const date = (k: string) => {
    const raw = n.props?.[k] ?? n.getAttribute?.(k);
    const ms = raw == null ? null : parseDateValue(raw);
    return ms == null ? null : ms / DAY_MS;
  };
  const min = date("min");
  let max = date("max");
  if (min != null && max != null && max < min) max = min;
  const stepRaw = n.props?.step ?? n.getAttribute?.("step");
  const any = stepRaw != null && String(stepRaw).trim().toLowerCase() === "any";
  const stepNumber = Number(stepRaw);
  const step = !any && Number.isFinite(stepNumber) && stepNumber > 0 ? stepNumber : 1;
  return { min, max, step, any };
}

/** `stepUp`/`stepDown` for a date input, in day units on the min/epoch step lattice. */
export function steppedDateValue(n: Control, raw: unknown, count: number) {
  const { min, max, step } = dateSpecOf(n);
  const text = raw == null ? "" : String(raw);
  if (count === 0) return text;
  const parsedMs = parseDateValue(text);
  const current = parsedMs == null ? 0 : parsedMs / DAY_MS;
  const base = min ?? 0;
  const q = (current - base) / step;
  const integral = stepIndex(q, Math.round);
  let v = current;
  let remaining = count;
  if (Math.abs(q - integral) >= 1e-9) {
    if (remaining < 0) {
      v = base + stepIndex(q, Math.floor) * step;
      remaining += 1;
    } else {
      v = base + stepIndex(q, Math.ceil) * step;
      remaining -= 1;
    }
  }
  v += step * remaining;
  if (max != null && v > max) v = base + Math.floor((max - base) / step) * step;
  if (min != null && v < min) v = base + Math.ceil((min - base) / step) * step;
  if (parsedMs != null && ((remaining < 0 && current < v) || (remaining > 0 && current > v))) return text;
  if (max != null) v = Math.min(max, v);
  if (min != null) v = Math.max(min, v);
  // Fractional steps still produce whole dates; halves step away from the current day.
  const rounded = Math.sign(v) * Math.floor(Math.abs(v) + 0.5);
  return formatDateValue(rounded * DAY_MS);
}

/** Whether the date input's `step` is `any`, which makes stepping methods throw. */
export function dateStepIsAny(n: Control) {
  return dateSpecOf(n).any;
}

/** A color input's scripted/default value: exactly `#rrggbb`, lowercase; anything else is black. */
export function sanitizeColorValue(raw: unknown) {
  const text = String(raw);
  return /^#[0-9a-fA-F]{6}$/.test(text) ? text.toLowerCase() : "#000000";
}
export const isColorInput = (n: Control) => n.tag === "input" && inputTypeOf(n) === "color";

/** A value written by script or a framework into a control: number, range and color inputs
 * sanitize it, other controls take its string as-is. */
export function controlWriteValue(n: Control, raw: unknown) {
  if (isRangeInput(n)) return sanitizeRange(n, raw);
  if (n.tag === "input" && inputTypeOf(n) === "number") return sanitizeNumberValue(raw);
  if (isColorInput(n)) return sanitizeColorValue(raw);
  if (isDateInput(n)) return sanitizeDateValue(raw);
  return String(raw);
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

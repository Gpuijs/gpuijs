import type { Props } from "./props.ts";

interface AttributeNode {
  props: Props;
  getAttribute(name: string): string | null;
  hasAttribute(name: string): boolean;
  setAttribute(name: string, value: unknown): void;
  removeAttribute(name: string): void;
}

type Span = "colSpan" | "rowSpan";

const REFLECTED = ["type", "placeholder", "title", "name", "href", "src", "checked", "disabled", "colSpan", "rowSpan"] as const;
const BOOLEAN = new Set(["checked", "disabled"]);
// colSpan/rowSpan are unsigned longs: absent/unparseable reads 1 (`rowSpan` 0 is real, to its group's end), clamped.
const SPAN_LIMITS = { colSpan: 1000, rowSpan: 65534 };
function reflectedSpan(n: AttributeNode, prop: Span) {
  const v = Number.parseInt(n.getAttribute(prop.toLowerCase()) ?? "", 10);
  if (Number.isNaN(v) || v < 0) return 1;
  if (v === 0) return prop === "rowSpan" ? 0 : 1;
  return Math.min(v, SPAN_LIMITS[prop]);
}
function setReflectedSpan(n: AttributeNode, prop: Span, v: number) {
  // WebIDL unsigned long conversion (`>>> 0` is exactly it: ToNumber, truncate toward zero,
  // mod 2^32, NaN/±∞ → 0, Symbol/BigInt throw), then reflection's range check (a value above
  // 2^31−1 keeps the default 1, so negatives read 1 as in browsers), then the clamp above:
  // the host table parser reads the stored string strictly, so it must be the canonical
  // integer the getter reports (`"2.5"` stores `"2"`, `colSpan` 0/NaN stores `"1"`).
  const u = v >>> 0;
  const value = u > 2147483647 ? 1 : u === 0 ? (prop === "colSpan" ? 1 : 0) : Math.min(u, SPAN_LIMITS[prop]);
  n.setAttribute(prop.toLowerCase(), value);
}
// Elements whose DOM interface has a `type` property a script might set.
const TYPED = new Set(["input", "button", "select", "textarea", "a", "ol", "li", "link", "style", "script", "source", "embed", "object", "menu"]);

function controlDefault(type: string) {
  return type === "input" ? "text" : type === "button" ? "submit" : undefined;
}

function isSpan(prop: string): prop is Span {
  return prop === "colSpan" || prop === "rowSpan";
}

export function reflectLibraryAttributes(inst: AttributeNode, type: string) {
  for (const prop of REFLECTED) {
    Object.defineProperty(inst, prop, {
      get: () => {
        if (prop === "type") return inst.props.type ?? controlDefault(type);
        if (BOOLEAN.has(prop)) return inst.hasAttribute(prop);
        return isSpan(prop) ? reflectedSpan(inst, prop) : inst.props[prop];
      },
      set: (value: unknown) => {
        if (isSpan(prop)) setReflectedSpan(inst, prop, value as number);
        else if (typeof value === "boolean") value ? inst.setAttribute(prop, "") : inst.removeAttribute(prop);
        else inst.setAttribute(prop, value);
      },
    });
  }
  reflectIframeAttributes(inst, type, true);
}

function reflectIframeAttributes(inst: AttributeNode, type: string, hasSrc = false) {
  if (type !== "iframe") return;
  for (const property of hasSrc ? ["srcdoc", "width", "height"] : ["src", "srcdoc", "width", "height"]) Object.defineProperty(inst, property, {
    get: () => inst.getAttribute(property) ?? "",
    set: (value: unknown) => inst.setAttribute(property, value),
    configurable: true,
  });
}

export function reflectReactAttributes(inst: AttributeNode, type: string) {
  reflectIframeAttributes(inst, type);
  // Only elements with a DOM `type` get the read-only accessor; it slows every other node.
  if (TYPED.has(type)) Object.defineProperty(inst, "type", {
    get: () => inst.props.type ?? controlDefault(type),
    set() {},
    enumerable: true,
  });
  if (type === "td" || type === "th") for (const prop of ["colSpan", "rowSpan"] as const) {
    Object.defineProperty(inst, prop, {
      get: () => reflectedSpan(inst, prop),
      set: (value: number) => setReflectedSpan(inst, prop, value),
    });
  }
}

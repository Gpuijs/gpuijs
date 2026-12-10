import { inspectStyle, type body } from "../adapters/index.ts";
import type { InspectedStyle } from "../protocol/messages.ts";

// The cascade lives in the host, so this answers with CSS initial values, plus the size, padding and
// border a host node knows once measured (`rect`) — what floating-ui and Radix Select position with.
const edges = (prefix: string, suffix: string, px: readonly number[] = []) =>
  Object.fromEntries(["Top", "Right", "Bottom", "Left"].map((side, i) => [prefix + side + suffix, `${px[i] ?? 0}px`]));
// A translation as a browser computes it, `matrix(1, 0, 0, 1, x, y)`: vaul reads how far a drawer
// was dragged from it. shortcut: px translations only (vaul's); any other transform reads 'none'.
const matrix = (transform = "") => {
  const m = transform.trim().match(/^translate(3d|X|Y)?\(([^)]*)\)$/);
  const px = (m?.[2] ?? "").split(",").map((v) => v.trim());
  if (!m || !px.every((v) => v === "0" || v.endsWith("px"))) return "none";
  const [a = 0, b = 0] = px.map(parseFloat);
  const [x, y] = m[1] === "Y" ? [0, a] : [a, m[1] === "X" ? 0 : b];
  return `matrix(1, 0, 0, 1, ${x}, ${y})`;
};
interface StyleTarget extends Partial<Pick<ReturnType<typeof body>, "dom" | "hid" | "isConnected">> {
  rect?: { padding?: readonly number[]; border?: readonly number[]; width?: number; height?: number };
  style?: Partial<CSSStyleDeclaration>;
  props?: { style?: Partial<CSSStyleDeclaration> };
  laidOut?(): { width?: number; height?: number };
}

export function getComputedStyle(el?: StyleTarget) {
  let snapshot: InspectedStyle | null | undefined;
  let custom: Map<string, string> | undefined;
  const computed = () => {
    if (snapshot === undefined) snapshot = inspectStyle(el);
    return snapshot;
  };
  const style = {
    ...edges("padding", "", el?.rect?.padding),
    ...edges("border", "Width", el?.rect?.border),
    get position() { return computed()?.position || el?.style?.position || el?.props?.style?.position || "static"; },
    get display() { return computed()?.display ?? "block"; },
    get direction() { return computed()?.direction ?? "ltr"; },
    get overflowX() { return computed()?.overflowX ?? "visible"; },
    get overflowY() { return computed()?.overflowY ?? "visible"; },
    get scrollBehavior() { return computed()?.scrollBehavior ?? "auto"; },
    get overflow(): string { return this.overflowX === this.overflowY ? this.overflowX : `${this.overflowX} ${this.overflowY}`; },
    ...{ willChange: "auto", contain: "none", containerType: "normal" },
    ...{ translate: "none", scale: "none", rotate: "none", perspective: "none" },
    transform: matrix(el?.style?.transform || el?.props?.style?.transform),
    ...{ filter: "none", backdropFilter: "none", animationName: "none" },
    // The host runs transitions and animations itself; to scripts (Base UI's Collapsible) none run.
    ...{ animationDuration: "0s", transitionDuration: "0s", transitionProperty: "none" },
    // shortcut: inline sizes only (Base UI's select reads its popup's max height); stylesheets' read 'none'.
    maxHeight: el?.style?.maxHeight || el?.props?.style?.maxHeight || "none",
    maxWidth: el?.style?.maxWidth || el?.props?.style?.maxWidth || "none",
    // Lazy, and laid out on the spot like `offsetWidth`: MUI X Charts sizes itself from these on mount.
    get width() {
      const w = el?.laidOut?.().width ?? el?.rect?.width;
      return w == null ? "auto" : `${w}px`;
    },
    get height() {
      const h = el?.laidOut?.().height ?? el?.rect?.height;
      return h == null ? "auto" : `${h}px`;
    },
    getPropertyValue(name: string): string {
      if (name.startsWith("--")) {
        custom ??= new Map();
        let value = custom.get(name);
        if (value === undefined) {
          value = inspectStyle(el, name) ?? el?.style?.getPropertyValue?.(name) ?? "";
          custom.set(name, value);
        }
        return value;
      }
      const key = name.replace(/-([a-z])/g, (_, letter: string) => letter.toUpperCase());
      const value = Object.hasOwn(style, key) ? style[key as keyof typeof style] : undefined;
      return typeof value === "string" ? value : "";
    },
  };
  return style;
}

import { cancelAnimationFrame, requestAnimationFrame, ResizeObserver } from "../adapters/index.ts";
import type { LayoutRect } from "../protocol/messages.ts";
import { viewportRect } from "../dom/layout-rect.ts";
import type { StyleDecl } from "../dom/style.ts";

type Bounds = Pick<LayoutRect, "x" | "y" | "width" | "height">;

interface ReportedBox extends Bounds {
  hasBox?: LayoutRect["hasBox"];
  border?: LayoutRect["border"];
  layoutBorder?: LayoutRect["layoutBorder"];
  overflow?: LayoutRect["overflow"];
  viewportTransform?: LayoutRect["viewportTransform"];
}

interface IntersectionTarget extends Element {
  parent?: IntersectionTarget | null;
  rect?: ReportedBox | null;
  props?: { style?: StyleDecl | string; hidden?: unknown; attrs?: Record<string, unknown> };
  style?: Pick<CSSStyleDeclaration, "overflow" | "overflowX" | "overflowY">;
  styleWrites?: StyleDecl;
  suspended?: boolean;
  scrolled?: readonly [number, number];
  closestSvg?(): unknown;
}

interface Environment {
  html(): IntersectionTarget;
  document(): Document;
  documentElement(): Element | undefined;
  viewport(): { width: number; height: number };
}

interface ObserverOptions {
  root?: IntersectionTarget | Document | null;
  rootMargin?: string;
  threshold?: number | readonly number[];
  thresholds?: readonly number[];
}

type ObserverRect = ReturnType<typeof ioRect>;
type ObserverEntry = Omit<IntersectionObserverEntry, "boundingClientRect" | "intersectionRect" | "rootBounds"> & {
  boundingClientRect: ObserverRect;
  intersectionRect: ObserverRect;
  rootBounds: ObserverRect;
};

type Observation = { isIntersecting: boolean; index: number; boxless: boolean };

// Visibility from the host's layout: an observed element intersects its root (the window, or
// a root element) after clipping by every ancestor between it and the root whose overflow
// clips on an axis — the root itself never clips, so a `rootMargin` reaches past an explicit
// scroll root's visible box and past the viewport-sized page scroller alike. The host
// reports that per axis in a measured rect's `overflow` ([clipsX, clipsY], from the computed
// style); a scroll container the host reported falls back to clipping both axes, then inline
// overflow. `rootMargin` expands the root bounds (px, or % of the root's size across that
// axis, as browsers resolve it). An entry is delivered when first observed and whenever
// `isIntersecting` or the count of thresholds the ratio has reached changes, pumped by a
// ResizeObserver on the target, root and ancestors (their boxes are what move) and by a
// per-frame loop while anything is observed, which is also how scroll-only movement (no
// size change) gets noticed. A target with no box (`display: none` on it or an ancestor)
// never intersects and must not be measured: measuring it would force a synchronous host
// layout every frame for a box the host will never create.
const ioRect = (x: number, y: number, width: number, height: number) => ({ x, y, top: y, left: x, right: x + width, bottom: y + height, width, height });
// A node's laid-out box, or null when it has none yet: `getBoundingClientRect` alone would
// answer zeros for an unmeasured node, which must not read as a 0×0 clipping ancestor.
const ioBox = (el?: IntersectionTarget | null) => {
  if (!el) return null;
  if (!el.rect) {
    try {
      el.getBoundingClientRect?.();
    } catch {}
  }
  return viewportRect(el) ?? null;
};
// The padding box (the border box less borders): the box a clipping ancestor clips to.
const ioClipBox = (el: IntersectionTarget) => {
  if (!el.rect) ioBox(el);
  const r = el.rect;
  if (!r || r.hasBox === false) return null;
  const [bt = 0, br = 0, bb = 0, bl = 0] = r.layoutBorder ?? r.border ?? [];
  const box = viewportRect(el, { x: r.x + bl, y: r.y + bt, width: Math.max(0, r.width - bl - br), height: Math.max(0, r.height - bt - bb) });
  return box ? { left: box.x, top: box.y, right: box.x + box.width, bottom: box.y + box.height } : null;
};
const ioClips = (el: IntersectionTarget) => {
  if (Array.isArray(el?.rect?.overflow)) return el.rect.overflow;
  const style = el?.style;
  const raw = el?.props?.style;
  const props = typeof raw === "string" ? undefined : raw;
  const x = style?.overflowX ?? props?.overflowX ?? style?.overflow ?? props?.overflow;
  const y = style?.overflowY ?? props?.overflowY ?? style?.overflow ?? props?.overflow;
  if (x == null && y == null) return el?.scrolled ? [true, true] : [false, false];
  const clip = (v: unknown) => v != null && String(v) !== "" && String(v) !== "visible";
  // As browsers compute it: `visible` on one axis becomes a clipping value when the other clips.
  return [clip(x) || (clip(y) && x === "visible"), clip(y) || (clip(x) && y === "visible")];
};
// Whether `el` or an ancestor is `display: none` (or `hidden`, or a suspended subtree the
// renderer wires as `display:none`), from the node's own props/writes only — checking must
// not measure anything, and must not create style state on the chain it walks. A class or
// stylesheet can hide a node without any of these showing; the per-frame pump notices that
// case as a target that still has no box after being measured once (see `#pump`).
const ioHidden = (el: IntersectionTarget) => {
  for (let e: IntersectionTarget | null | undefined = el; e; e = e.parent) {
    if (e.suspended) return true;
    const style = e.props?.style;
    const display = e.styleWrites && "display" in e.styleWrites ? e.styleWrites.display : typeof style === "string" ? null : style?.display;
    if (display === "none") return true;
    if (typeof style === "string" && /(?:^|;)\s*display\s*:\s*none\b/i.test(style)) return true;
    if (e.props?.hidden || e.props?.attrs?.hidden || e.hasAttribute?.("hidden")) return true;
  }
  return false;
};
const ioMargins = (text: string) => {
  const parts = String(text ?? "0px").trim().split(/\s+/).filter(Boolean);
  const bad = !parts.length || parts.length > 4 || parts.some((p) => !/^-?\d+(?:\.\d+)?(px|%)$/.test(p));
  if (bad) throw new DOMException(`Failed to construct 'IntersectionObserver': rootMargin must be one to four px or % values`, "SyntaxError");
  const values = parts.map((p) => ({ value: parseFloat(p), unit: p.endsWith("%") ? "%" : "px", raw: p }));
  const [a, b, c, d] = values;
  const four = values.length === 1 ? [a, a, a, a] : values.length === 2 ? [a, b, a, b] : values.length === 3 ? [a, b, c, b] : [a, b, c, d];
  return { four, text: four.map((m) => m.raw).join(" ") };
};
function isRootElement(root: IntersectionTarget | Document): root is IntersectionTarget {
  return root.nodeType === 1;
}

export function createIntersectionObserver(env: Environment) {
  return class IntersectionObserver {
    readonly root: IntersectionTarget | null;
    readonly rootMargin: string;
    readonly thresholds: readonly number[];
    #callback: (entries: ObserverEntry[], observer: IntersectionObserver) => void;
    #rootEl: IntersectionTarget | null;
    #margins: ReturnType<typeof ioMargins>["four"];
    #targets = new Map<IntersectionTarget, Observation | null>();
    #queue: ObserverEntry[] = [];
    #scheduled = false;
    #raf = 0;
    #observer: ResizeObserver;
    constructor(callback: (entries: ObserverEntry[], observer: IntersectionObserver) => void, options: ObserverOptions = {}) {
      if (typeof callback !== "function") throw new TypeError("IntersectionObserver constructor: callback must be a function");
      this.#callback = callback;
      const root = options.root ?? null;
      // The document (and its root element) mean the viewport, as in a browser.
      const rootEl = root == null || root === env.document() || root === env.documentElement() ? null : root;
      if (rootEl && !isRootElement(rootEl)) throw new TypeError("IntersectionObserver constructor: root must be an Element, the document, or null");
      this.#rootEl = rootEl;
      this.root = this.#rootEl;
      const { four, text } = ioMargins(options.rootMargin ?? "0px");
      this.#margins = four;
      this.rootMargin = text;
      const list = [options.thresholds ?? options.threshold ?? 0].flat() as number[];
      for (const t of list) {
        if (typeof t !== "number" || !Number.isFinite(t) || t < 0 || t > 1) {
          throw new RangeError("Failed to construct 'IntersectionObserver': thresholds must be numbers between 0 and 1");
        }
      }
      this.thresholds = [...list].sort((x, y) => x - y);
      this.#observer = new ResizeObserver(() => this.#pump());
    }
    // `rectOnly`: the bounds from boxes already reported, for a hidden target's entry —
    // measuring the root for it would force the layout this path exists to avoid.
    #rootBounds(rectOnly = false) {
      const base = this.#rootEl ? (rectOnly ? viewportRect(this.#rootEl) : ioBox(this.#rootEl)) : null;
      const fallback = { x: 0, y: 0, ...env.viewport() };
      const r = base ?? fallback;
      const [top, right, bottom, left] = this.#margins.map((m, i) => (m.unit === "%" ? (m.value / 100) * (i % 2 ? r.width : r.height) : m.value));
      const x = r.x - left, y = r.y - top;
      return ioRect(x, y, Math.max(0, r.width + left + right), Math.max(0, r.height + top + bottom));
    }
    // The entry for a target with no box: measured or not, it does not intersect.
    #boxlessEntry(target: IntersectionTarget) {
      const zero = ioRect(0, 0, 0, 0);
      return { target, time: performance.now(), isIntersecting: false, intersectionRatio: 0, boundingClientRect: zero, intersectionRect: zero, rootBounds: this.#rootBounds(true) };
    }
    #entry(target: IntersectionTarget) {
      // No box, no measurement: a hidden target (or one a previous pump already measured
      // and found boxless) is reported from no rect at all, so the per-frame loop cannot
      // force a synchronous host layout for it every frame. It recovers through the
      // ResizeObserver above when the host reports a box for it again.
      if (target.rect?.hasBox === false || ioHidden(target) || (this.#targets.get(target)?.boxless && !target.rect)) {
        return this.#boxlessEntry(target);
      }
      const r = target.getBoundingClientRect();
      let [left, top, right, bottom] = [r.x, r.y, r.x + r.width, r.y + r.height];
      let inside = this.#rootEl == null || target === this.#rootEl;
      // The root itself does not clip at its padding box: the margin-expanded root bounds
      // are the boundary (a rootMargin reaches past a scroll root's visible box, as in a
      // browser), so clipping stops at the ancestors between target and root. With no
      // explicit root the boundary is the document element — the host's page scroller,
      // whose box is the unexpanded viewport; clipping to it first would make a positive
      // rootMargin unable to detect below-the-fold targets ahead of time.
      const boundary = this.#rootEl ?? env.html();
      for (let a = target.parent; a; a = a.parent) {
        if (a === boundary || a === env.documentElement()) {
          inside = true;
          break;
        }
        const [cx, cy] = ioClips(a);
        if (cx || cy) {
          const box = ioClipBox(a);
          if (box) {
            if (cx) [left, right] = [Math.max(left, box.left), Math.min(right, box.right)];
            if (cy) [top, bottom] = [Math.max(top, box.top), Math.min(bottom, box.bottom)];
          }
        }
      }
      const root = this.#rootBounds();
      const [il, it, ir, ib] = [Math.max(left, root.left), Math.max(top, root.top), Math.min(right, root.right), Math.min(bottom, root.bottom)];
      // Edge-adjacent counts as intersecting, as in a browser (a zero-area overlap at the edge).
      const isIntersecting = inside && ir >= il && ib >= it;
      const area = r.width * r.height;
      const ratio = area ? Math.min(1, Math.max(0, (Math.max(0, ir - il) * Math.max(0, ib - it)) / area)) : isIntersecting ? 1 : 0;
      const rect = isIntersecting
        ? ioRect(il, it, Math.max(0, ir - il), Math.max(0, ib - it))
        : ioRect(Math.min(Math.max(il, root.left), root.right), Math.min(Math.max(it, root.top), root.bottom), 0, 0);
      return { target, time: performance.now(), isIntersecting, intersectionRatio: ratio, boundingClientRect: r, intersectionRect: rect, rootBounds: root };
    }
    #pump() {
      for (const target of this.#targets.keys()) {
        const prev = this.#targets.get(target);
        let entry = this.#entry(target);
        // Measuring a target the host never boxes (hidden by a class or stylesheet, which
        // `#entry` cannot see in JS) leaves it rectless: report it boxless now, and never
        // measure it again until the host reports a box (the ResizeObserver above pumps
        // then, and this target has a rect). SVG inners measure from attributes and may
        // legitimately have no `rect`, so they are not boxless.
        const boxless = target.rect?.hasBox === false || (!target.rect && !target.closestSvg?.());
        if (boxless) entry = this.#boxlessEntry(target);
        const index = this.thresholds.filter((t) => entry.intersectionRatio >= t).length;
        if (!prev || prev.isIntersecting !== entry.isIntersecting || prev.index !== index || prev.boxless !== boxless) {
          this.#targets.set(target, { isIntersecting: entry.isIntersecting, index, boxless });
          if (!prev || prev.isIntersecting !== entry.isIntersecting || prev.index !== index) this.#queue.push(entry);
        }
      }
      if (this.#queue.length && !this.#scheduled) {
        this.#scheduled = true;
        queueMicrotask(() => {
          this.#scheduled = false;
          const records = this.#queue.splice(0);
          if (records.length) this.#callback(records, this);
        });
      }
    }
    #loop() {
      if (this.#raf || !this.#targets.size) return;
      this.#raf = requestAnimationFrame(() => {
        this.#raf = 0;
        this.#pump();
        this.#loop();
      });
    }
    observe(target: IntersectionTarget) {
      if (this.#targets.has(target)) return;
      this.#targets.set(target, null);
      // Observing the chain measures it: the ancestors' boxes are the clipping boxes.
      this.#observer.observe(target);
      if (this.#rootEl) this.#observer.observe(this.#rootEl);
      for (let a = target.parent; a; a = a.parent) this.#observer.observe(a);
      this.#pump();
      this.#loop();
    }
    unobserve(target: IntersectionTarget) {
      if (!this.#targets.delete(target)) return;
      this.#observer.unobserve(target);
      this.#queue = this.#queue.filter((e) => e.target !== target);
      if (!this.#targets.size && this.#raf) cancelAnimationFrame(this.#raf), (this.#raf = 0);
    }
    disconnect() {
      this.#targets.clear();
      this.#queue = [];
      this.#observer.disconnect();
      if (this.#raf) cancelAnimationFrame(this.#raf), (this.#raf = 0);
    }
    takeRecords = () => this.#queue.splice(0);
  };
}

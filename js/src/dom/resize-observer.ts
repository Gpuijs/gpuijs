import type { LayoutRect } from "../protocol/messages.ts";

type Report = Partial<LayoutRect>;

interface ResizeTarget extends Element {
  hid: number;
  rect?: Report;
  observers?: Set<Observer>;
}

interface Observer {
  observe(element: Element, options?: ResizeObserverOptions): void;
  unobserve(element: Element): void;
  disconnect(): void;
  notify(element: ResizeTarget): void;
}

type ObserverCallback = (entries: ResizeObserverEntry[], observer: Observer) => void;

interface Hooks {
  emitProps(target: ResizeTarget): void;
  flush(): void;
  isLive(id: number): boolean;
}

function isResizeTarget(element?: Element | null): element is ResizeTarget {
  return typeof (element as Partial<ResizeTarget> | null | undefined)?.hid === "number" && (element as ResizeTarget).hid >= 0;
}

export function domRect({ x = 0, y = 0, width = 0, height = 0 }: Report = {}): DOMRect {
  if (typeof globalThis.DOMRect === "function") return new globalThis.DOMRect(x, y, width, height);
  return { x, y, left: x, top: y, right: x + width, bottom: y + height, width, height, toJSON: () => ({ x, y, width, height }) };
}

export function makeResizeObserver({ emitProps, flush, isLive }: Hooks): new (callback: ObserverCallback) => Observer {
  return class ResizeObserver implements Observer {
    #callback: ObserverCallback;
    #targets = new Map<ResizeTarget, {
      box: ResizeObserverBoxOptions;
      last?: ResizeObserverSize;
    }>();
    constructor(callback: ObserverCallback) {
      this.#callback = callback;
    }
    observe(target: Element | null | undefined, { box = "content-box" }: ResizeObserverOptions = {}) {
      if (!isResizeTarget(target) || this.#targets.get(target)?.box === box) return;
      this.#targets.set(target, { box });
      (target.observers ??= new Set()).add(this);
      emitProps(target);
      flush();
      // Like the DOM, an observation starts with the current size.
      if (target.rect) queueMicrotask(() => this.#targets.has(target) && this.notify(target));
    }
    unobserve(target: Element) {
      if (!isResizeTarget(target) || !this.#targets.delete(target)) return;
      target.observers?.delete(this);
      if (isLive(target.hid)) {
        emitProps(target);
        flush();
      }
    }
    disconnect() {
      for (const t of this.#targets.keys()) this.unobserve(t);
    }
    notify(target: ResizeTarget) {
      const observation = this.#targets.get(target);
      if (!observation || !target.rect) return;
      const { width = 0, height = 0, padding = [], border = [], layoutPadding = padding, layoutBorder = border,
        scale = globalThis.devicePixelRatio ?? 1, deviceContentWidth, deviceContentHeight } = target.rect;
      const [padTop = 0, padRight = 0, padBottom = 0, padLeft = 0] = padding;
      const [borderTop = 0, borderRight = 0, borderBottom = 0, borderLeft = 0] = border;
      const contentWidth = Math.max(0, width - padLeft - padRight - borderLeft - borderRight);
      const contentHeight = Math.max(0, height - padTop - padBottom - borderTop - borderBottom);
      const [layoutPadTop = 0, layoutPadRight = 0, layoutPadBottom = 0, layoutPadLeft = 0] = layoutPadding;
      const [layoutBorderTop = 0, layoutBorderRight = 0, layoutBorderBottom = 0, layoutBorderLeft = 0] = layoutBorder;
      const layoutWidth = Math.max(0, width - layoutPadLeft - layoutPadRight - layoutBorderLeft - layoutBorderRight);
      const layoutHeight = Math.max(0, height - layoutPadTop - layoutPadBottom - layoutBorderTop - layoutBorderBottom);
      const deviceWidth = deviceContentWidth ?? Math.round(layoutWidth * scale);
      const deviceHeight = deviceContentHeight ?? Math.round(layoutHeight * scale);
      const size = observation.box === "border-box" ? { inlineSize: width, blockSize: height }
        : observation.box === "device-pixel-content-box" ? { inlineSize: deviceWidth, blockSize: deviceHeight }
        : { inlineSize: contentWidth, blockSize: contentHeight };
      if (observation.last?.inlineSize === size.inlineSize && observation.last.blockSize === size.blockSize) return;
      observation.last = size;
      this.#callback([{
        target,
        contentRect: domRect({ x: padLeft, y: padTop, width: contentWidth, height: contentHeight }),
        borderBoxSize: [{ inlineSize: width, blockSize: height }],
        contentBoxSize: [{ inlineSize: contentWidth, blockSize: contentHeight }],
        devicePixelContentBoxSize: [{ inlineSize: deviceWidth, blockSize: deviceHeight }],
      }], this);
    }
  };
}

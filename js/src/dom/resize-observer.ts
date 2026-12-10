import type { LayoutRect } from "../protocol/messages.ts";
import { layoutRect } from "./layout-rect.ts";

type Report = Partial<LayoutRect>;

interface ResizeTarget extends Element {
  hid: number;
  rect?: Report;
  observers?: Set<Observer>;
}

interface Observer {
  observe(element: Element): void;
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
  // shortcut: contentRect is the border box (no padding/border info in JS); fine for unpadded chart and scroll containers.
  return class ResizeObserver implements Observer {
    #callback: ObserverCallback;
    #targets = new Set<ResizeTarget>();
    constructor(callback: ObserverCallback) {
      this.#callback = callback;
    }
    observe(target: Element | null | undefined) {
      if (!isResizeTarget(target) || this.#targets.has(target)) return;
      this.#targets.add(target);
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
      for (const t of [...this.#targets]) this.unobserve(t);
    }
    notify(target: ResizeTarget) {
      const rect = domRect(layoutRect(target));
      const borderBox = [{ inlineSize: rect.width, blockSize: rect.height }];
      const [padTop = 0, padRight = 0, padBottom = 0, padLeft = 0] = target.rect?.padding ?? [];
      const [borderTop = 0, borderRight = 0, borderBottom = 0, borderLeft = 0] = target.rect?.border ?? [];
      const contentWidth = Math.max(0, rect.width - padLeft - padRight - borderLeft - borderRight);
      const contentHeight = Math.max(0, rect.height - padTop - padBottom - borderTop - borderBottom);
      const contentBox = [{ inlineSize: contentWidth, blockSize: contentHeight }];
      const [layoutPadTop = 0, layoutPadRight = 0, layoutPadBottom = 0, layoutPadLeft = 0] = target.rect?.layoutPadding ?? target.rect?.padding ?? [];
      const [layoutBorderTop = 0, layoutBorderRight = 0, layoutBorderBottom = 0, layoutBorderLeft = 0] = target.rect?.layoutBorder ?? target.rect?.border ?? [];
      const layoutWidth = Math.max(0, rect.width - layoutPadLeft - layoutPadRight - layoutBorderLeft - layoutBorderRight);
      const layoutHeight = Math.max(0, rect.height - layoutPadTop - layoutPadBottom - layoutBorderTop - layoutBorderBottom);
      const dpr = target.rect?.scale ?? globalThis.devicePixelRatio ?? 1;
      const deviceWidth = target.rect?.deviceContentWidth ?? Math.round(layoutWidth * dpr);
      const deviceHeight = target.rect?.deviceContentHeight ?? Math.round(layoutHeight * dpr);
      const deviceBox = [{ inlineSize: deviceWidth, blockSize: deviceHeight }];
      this.#callback([{ target, contentRect: rect, borderBoxSize: borderBox, contentBoxSize: contentBox, devicePixelContentBoxSize: deviceBox }], this);
    }
  };
}

import { isWindowRoot } from "./document-owner.ts";

export interface Listener {
  capture: boolean;
  once?: boolean;
  listener: EventListenerOrEventListenerObject;
}

interface EventNode {
  hid?: number | null;
  tag?: string;
  parent?: EventNode | null;
  listeners?: Record<string, Listener[]>;
  getRootNode?(): Document | EventNode;
  removeEventListener(type: string, listener: EventListenerOrEventListenerObject, capture: boolean): void;
}

interface PhasedTarget {
  dispatchCapture?(event: Event): boolean;
  dispatchBubble?(event: Event): boolean;
  dispatchEvent?(event: Event): boolean;
}

// Bun clears an event's stop flags when a native dispatch ends, and gpuijs dispatches one event
// through several targets (window, document, host nodes): the flags are kept here instead.
// 1: stopPropagation, 2: stopImmediatePropagation.
export const STOPPED = Symbol("stopped");
export type TrackedEvent = Event & { [STOPPED]?: 0 | 1 | 2 };

export function trackStops<T extends TrackedEvent>(event: T): T {
  if (event[STOPPED] !== undefined) return event;
  event[STOPPED] = 0;
  const { stopPropagation, stopImmediatePropagation } = event;
  return Object.defineProperties(event, {
    stopPropagation: { value: () => ((event[STOPPED] ||= 1), stopPropagation.call(event)), configurable: true },
    stopImmediatePropagation: { value: () => ((event[STOPPED] = 2), stopImmediatePropagation.call(event)), configurable: true },
    cancelBubble: { get: () => Boolean(event[STOPPED]), set: (v: boolean) => v && event.stopPropagation(), configurable: true },
  });
}
export const setEventPhase = (event: Event, currentTarget: object | null, eventPhase: number) => Object.defineProperties(event, { currentTarget: { value: currentTarget, configurable: true }, eventPhase: { value: eventPhase, configurable: true } });
// `window`'s and `document`'s capture listeners are kept apart so gpuijs runs them before any element
// hears an event, as a browser's capture phase does (Radix Select cancels the release of the press
// that opened it).
export function phased<T extends object>(
  obj: T,
  base: EventTarget = obj as T & EventTarget,
  scope?: (type: string) => object | undefined,
) {
  const targets = (bubble: EventTarget) => ({
    capture: new EventTarget(),
    bubble: { add: bubble.addEventListener.bind(bubble), remove: bubble.removeEventListener.bind(bubble), fire: bubble.dispatchEvent.bind(bubble) },
  });
  const defaults = targets(base);
  const scoped = new WeakMap<object, ReturnType<typeof targets>>();
  const listeners = (type: string) => {
    const owner = scope?.(type);
    if (!owner) return defaults;
    let phases = scoped.get(owner);
    if (!phases) scoped.set(owner, phases = targets(new EventTarget()));
    return phases;
  };
  const inCapture = (o?: boolean | EventListenerOptions) => o === true || (typeof o === "object" && o?.capture === true);
  return Object.assign(obj, {
    addEventListener: (type: string, l: EventListenerOrEventListenerObject | null, o?: boolean | AddEventListenerOptions) => {
      const { capture, bubble } = listeners(type);
      return inCapture(o) ? capture.addEventListener(type, l, o) : bubble.add(type, l, o);
    },
    removeEventListener: (type: string, l: EventListenerOrEventListenerObject | null, o?: boolean | EventListenerOptions) => {
      const { capture, bubble } = listeners(type);
      return inCapture(o) ? capture.removeEventListener(type, l, o) : bubble.remove(type, l, o);
    },
    dispatchCapture: (e: Event) => listeners(e.type).capture.dispatchEvent(e),
    dispatchBubble: (e: Event) => listeners(e.type).bubble.fire(e),
    dispatchEvent: (e: Event) => {
      trackStops(e);
      const { capture, bubble } = listeners(e.type);
      capture.dispatchEvent(e);
      return e.cancelBubble ? !e.defaultPrevented : bubble.fire(e);
    },
  });
}

// `node`'s listeners for one phase, unless propagation was stopped.
function invoke(node: EventNode, event: TrackedEvent, capture: boolean, phase: number) {
  const list = node.listeners?.[event.type];
  if (!list?.length || event[STOPPED]) return;
  setEventPhase(event, node, phase);
  for (const l of [...list]) {
    if ((event as TrackedEvent)[STOPPED] === 2) return;
    if (l.capture !== capture || !node.listeners?.[event.type]?.includes(l)) continue;
    if (l.once) node.removeEventListener(event.type, l.listener, l.capture);
    typeof l.listener === "function" ? l.listener.call(node as unknown as EventTarget, event) : l.listener.handleEvent(event);
  }
}
function captureAt(event: TrackedEvent, targets: PhasedTarget[]) {
  for (const target of targets) {
    if (!target?.dispatchCapture || event[STOPPED]) continue;
    setEventPhase(event, target, 1);
    target.dispatchCapture(event);
  }
}

// `window`'s and `document`'s capture listeners, which hear an event before anything else.
export function captureOutside(event: TrackedEvent) {
  trackStops(event);
  captureAt(event, [globalThis, globalThis.document] as PhasedTarget[]);
}
// The DOM's dispatch: capture from `window` down to the target, the target, then bubbling back up.
// `outerCaptured`: `window`'s and `document`'s capture listeners have heard it already (host events
// run them before React's handlers).
export function propagate(event: TrackedEvent, target: EventNode, outerCaptured = false) {
  trackStops(event);
  const path: EventNode[] = [];
  for (let n: EventNode | null | undefined = target; n; n = n.parent) path.push(n);
  const top = path.at(-1)!;
  const root = top.getRootNode ? top.getRootNode() : top.tag === "html" ? globalThis.document : top;
  const doc = root && (root === globalThis.document || ("nodeType" in root && root.nodeType === 9)) ? root as Document : null;
  const outer: PhasedTarget[] = doc ? [doc] : [];
  if (isWindowRoot(top) || (doc && doc === globalThis.document)) outer.push(globalThis);
  Object.defineProperty(event, "target", { value: target, configurable: true });
  if (!Object.hasOwn(event, "composedPath")) Object.defineProperty(event, "composedPath", { value: () => [...path, ...outer], configurable: true });
  if (!outerCaptured && outer.length) captureAt(event, [...outer].reverse());
  for (let i = path.length - 1; i > 0; i--) invoke(path[i], event, true, 1);
  invoke(target, event, true, 2);
  invoke(target, event, false, 2);
  if (!event.bubbles) return setEventPhase(event, null, 0);
  for (let i = 1; i < path.length; i++) invoke(path[i], event, false, 3);
  for (const o of outer) if (!event[STOPPED]) setEventPhase(event, o, 3), (o.dispatchBubble ?? o.dispatchEvent)?.call(o, event);
  setEventPhase(event, null, 0);
}

import { createElement, type ElementType, type ReactNode } from "react";
import { createRenderer } from "./src/dom/renderer.ts";
import type { HostElement } from "./src/dom/host-node.ts";
import type { DataTransfer } from "./src/dom/data-transfer.ts";
import type { AppFrame, CommitOp, HostMessage } from "./src/protocol/messages.ts";
import { attachHost, hostEvent } from "./src/native/native.ts";
import type { ShellHost } from "./src/native/host.ts";

// Captured frames are read field by field in assertions across several frame kinds.
type Keys<T> = T extends unknown ? keyof T : never;
type Field<T, K extends PropertyKey> = T extends unknown ? K extends keyof T ? T[K] : never : never;
type Fields<T> = { [K in Keys<T>]?: Field<T, K> };

export type CapturedOp = Fields<CommitOp>;
export type CapturedFrame = Omit<Fields<Exclude<AppFrame, { t: "commit" }>>, "t"> & {
  t: AppFrame["t"];
  ops?: readonly CapturedOp[];
};

export type TestEvent = Event & {
  target: EventTarget & HostElement;
  currentTarget: EventTarget & HostElement;
  relatedTarget: (EventTarget & HostElement) | null;
  dataTransfer: DataTransfer;
  clipboardData: DataTransfer;
  clientX: number;
  clientY: number;
  pageY: number;
  screenX: number;
  buttons: number;
  pointerId: number;
  pressure: number;
  isPrimary: boolean;
  detail: number;
  key: string;
  code: string;
  repeat: boolean;
  keyCode: number;
  which: number;
  shiftKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  inputType: string;
  data: string | null;
  oldState: string;
  newState: string;
  animationName: string;
  elapsedTime: number;
  propertyName: string;
  deltaX: number;
  deltaY: number;
  deltaMode: number;
  reason?: number;
  replaced?: boolean;
  action?: string;
  getModifierState(modifier: string): boolean;
};

type TestProps = Record<string, unknown> & {
  ref?: ((node: HostElement) => unknown) | object | null;
  [handler: `on${string}`]: ((event: TestEvent) => unknown) | undefined;
};

// Tests exercise custom host props and refs which are wider than React DOM's declarations.
export function h(type: ElementType, props?: TestProps | null, ...children: ReactNode[]) {
  return createElement(type, props, ...children);
}

export function attachTestHost(host: Pick<ShellHost, "send"> & Partial<ShellHost>) {
  attachHost({
    start() {},
    connect() {},
    started: () => true,
    windowStarted: () => false,
    scopedWindow: () => null,
    render() {},
    ...host,
  });
}

type ShellEvent = Extract<HostMessage, { t: "event" }>;
export function reportHostEvent(event: Partial<ShellEvent> & { type: string }) {
  return hostEvent({ t: "event", id: 0, ...event });
}

// Some suites intentionally replace browser globals with smaller host objects.
export const testGlobals = globalThis as unknown as Record<string, unknown>;

export function testListener(listener: (event: TestEvent) => unknown): EventListener {
  return listener as EventListener;
}

export const nextTurn = () => Bun.sleep(0);
export const waitForRender = () => Bun.sleep(20);

export function captureRender(element: ReactNode) {
  const sent: CapturedFrame[] = [];
  const r = createRenderer((frame) => frame.t !== "settled" && sent.push(frame));
  r.render(element);
  return { r, sent };
}

export function opsOf(frames: readonly CapturedFrame[]) {
  return frames.flatMap((frame) => frame.ops ?? []);
}

export function lastWireProps(frames: readonly CapturedFrame[], id: number | undefined) {
  const op = opsOf(frames).findLast((op) => (op.set ?? op.el)?.[0] === id);
  return op?.set?.[1] ?? op?.el?.[2];
}

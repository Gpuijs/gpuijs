import type { HostElement } from "./src/dom/host-node.ts";
import type { AppFrame, CommitOp, LayoutRect } from "./src/protocol/messages.ts";

// These validators check fixture expectations on frames captured from the typed runtime.
type FrameKind = AppFrame["t"];
type FrameOf<Kind extends FrameKind, Frame = AppFrame> =
  Frame extends AppFrame ? Kind extends Frame["t"] ? Frame & { t: Kind } : never : never;
type KeysOf<T> = T extends unknown ? keyof T : never;
type OpKind = KeysOf<CommitOp>;
type OpOf<Kind extends OpKind> = Extract<CommitOp, Record<Kind, unknown>>;

export function requireValue<T>(value: T, label: string): NonNullable<T> {
  if (value == null) throw new Error(`Expected ${label}, received ${value}`);
  return value;
}

export function hostId(node: Pick<HostElement, "hid">) {
  return requireValue(node.hid, "a host node ID");
}

interface HostBox {
  hid: number;
  rect?: Partial<LayoutRect>;
}

export function requireHostBox(node: Node | null): HostBox {
  if (!node || !("hid" in node) || typeof node.hid !== "number" || !("laidOut" in node) || typeof node.laidOut !== "function") {
    throw new Error(`Expected a gpuijs host element, received ${node?.nodeName ?? "no node"}`);
  }
  return node as Node & HostBox;
}

export function isFrame<Kind extends FrameKind>(kind: Kind) {
  return (frame: AppFrame | undefined): frame is FrameOf<Kind> => frame?.t === kind;
}

export function requireFrame<Kind extends FrameKind>(frame: AppFrame | undefined, kind: Kind): FrameOf<Kind> {
  if (!isFrame(kind)(frame)) {
    throw new Error(`Expected a "${kind}" frame, received ${frame ? `"${frame.t}"` : "no frame"}`);
  }
  return frame;
}

export function requestId(frame: AppFrame | undefined): number {
  if (frame && "req" in frame && typeof frame.req === "number") return frame.req;
  throw new Error(`Expected a request ID, received ${frame ? `a "${frame.t}" frame without one` : "no frame"}`);
}

export function isOp<Kind extends OpKind>(kind: Kind) {
  return (op: CommitOp): op is OpOf<Kind> => kind in op;
}

export function requireOp<Kind extends OpKind>(op: CommitOp | undefined, kind: Kind): OpOf<Kind>[Kind] {
  if (!op || !isOp(kind)(op)) {
    throw new Error(`Expected a "${kind}" operation, received ${op ? Object.keys(op).join(", ") : "no operation"}`);
  }
  return op[kind];
}

export function opsOf(frames: readonly AppFrame[]) {
  return frames.filter(isFrame("commit")).flatMap((frame) => frame.ops);
}

export function commitOps(frame: AppFrame | undefined) {
  return requireFrame(frame, "commit").ops;
}

export function elementOps(ops: readonly CommitOp[], tag: string) {
  return ops.filter(isOp("el")).map(({ el }) => el).filter(([, name]) => name === tag);
}

export function elementOp(ops: readonly CommitOp[], tag: string) {
  return requireValue(elementOps(ops, tag)[0], `an element creation for <${tag}>`);
}

export function lastSetProps(ops: readonly CommitOp[], id: number | undefined) {
  return ops.filter(isOp("set")).findLast((op) => op.set[0] === id)?.set[1];
}

export function lastWireProps(ops: readonly CommitOp[], id: number | undefined) {
  const op = ops.findLast((op) =>
    ("set" in op && op.set[0] === id) || ("el" in op && op.el[0] === id),
  );
  if (op && "set" in op) return op.set[1];
  if (op && "el" in op) return op.el[2];
}

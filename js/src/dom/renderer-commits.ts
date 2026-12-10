import type { AppFrame, CommitOp } from "../protocol/messages.ts";
import { sameWire } from "./props.ts";
import { waitForHost } from "../protocol/transport.ts";
import { type HostElement } from "./host-node.ts";
import type { wireProps } from "./wire-props.ts";
import type { RendererReport } from "./renderer-dom-events.ts";

// One window's pending tree changes and synchronous layout reads.
type LiveNode = HostElement & { hid: number };

interface CommitOptions {
  send(frame: AppFrame): void;
  instances: ReadonlyMap<number | null | undefined, HostElement>;
  wire(node: HostElement): ReturnType<typeof wireProps>;
  syncEditing(): void;
  dispatch(report: RendererReport): void;
  flushSheets(): void;
}

export function createRendererCommits({ send, instances, wire, syncEditing, dispatch, flushSheets }: CommitOptions) {
  let ops: CommitOp[] = [];
  let hostClosed = false;
  // Nodes whose style changed outside a React commit, and canvases drawn in this task.
  const restyled = new Set<HostElement>();
  const painted = new Set<HostElement>();
  let flushQueued = false;

  // Library-built nodes are edited outside React commits. Send at the end of the task or
  // before a synchronous layout read.
  function later() {
    if (flushQueued) return;
    flushQueued = true;
    queueMicrotask(() => {
      flushQueued = false;
      flushStyleWrites();
    });
  }

  // Known to the host: created and not freed (see `forget`).
  const live = (n: HostElement): n is LiveNode => n.hid != null && instances.has(n.hid);

  // A geometry read can need its ancestors' boxes too. Mark all requested
  // nodes before flushing so one layout can answer the whole read.
  function markMeasured(node: HostElement) {
    for (let n: HostElement | null = node; n && !n.rect && !n.measured; n = n.parent) {
      n.measured = true;
      if (instances.has(n.hid)) emitProps(n);
    }
  }

  function emitProps(inst: HostElement) {
    // Deleted by React and freed in the host: a library may still write to it (FullCalendar's
    // resize handling after the calendar unmounts).
    if (!live(inst)) return;
    const next = wire(inst);
    if (!sameWire(next, inst.wired)) {
      inst.wired = next;
      ops.push({ set: [inst.hid, next] });
    }
  }

  function queueStyleWrite(node: HostElement) {
    if (!restyled.size) queueMicrotask(flushStyleWrites);
    restyled.add(node);
  }

  function flushStyleWrites() {
    for (const n of restyled) if (instances.has(n.hid)) emitProps(n);
    restyled.clear();
    flush();
  }
  // Blocks until the host has laid out everything sent so far, then takes every measured rect: a
  // browser's forced layout. Outside the host (tests) there is nothing to wait for.
  function syncLayout(node: HostElement, point?: readonly [number, number], stack?: true) {
    if (hostClosed || !process.env.GPUIJS_SYNC) return;
    const started = process.env.GPUIJS_PROFILE === undefined ? undefined : performance.now();
    flushSheets();
    flushStyleWrites();
    send({ t: "sync", point, stack });
    const answer = waitForHost();
    const entries = Object.entries(answer.rects);
    if (started !== undefined) {
      const elapsed = performance.now() - started;
      if (elapsed > 1000 / 60) {
        console.error(`[gpuijs profile] sync layout ${elapsed.toFixed(2)} ms (${entries.length} rects)`);
        if (process.env.GPUIJS_PROFILE_LAYOUT_CALLERS === "1") {
          const stack = new Error().stack?.split("\n").slice(2, 9).join("\n") ?? "";
          console.error(`[gpuijs profile] layout caller for <${node.tag}>\n${stack}`);
        }
      }
    }
    for (const [id, rect] of entries) dispatch({ type: "resize", id: Number(id), rect, sync: true });
    return answer;
  }
  function inspect<T>(request: Extract<AppFrame, { t: "inspect" }>["request"]): T | null {
    if (hostClosed || !process.env.GPUIJS_SYNC) return null;
    if (request.kind === "style") {
      flushSheets();
      flushStyleWrites();
    }
    send({ t: "inspect", request });
    return waitForHost<{ value: T | null }>().value;
  }
  function sendPixels() {
    flush();
    for (const n of painted) {
      if (!live(n)) continue;
      const { width, height, data } = n.pixels?.() ?? {};
      if (width && height && data) send({ t: "pixels", id: n.hid, width, height, data });
    }
    painted.clear();
  }
  function flush() {
    if (ops.length) {
      send({ t: "commit", ops });
      ops = [];
    }
    syncEditing();
  }

  return {
    queue: (op: CommitOp) => { ops.push(op); },
    flush,
    later,
    live,
    emitProps,
    markMeasured,
    syncLayout,
    inspect,
    flushStyleWrites,
    queueStyleWrite,
    stylesPending: () => restyled.size > 0,
    markStyle: (node: HostElement) => { restyled.add(node); },
    paint(node: HostElement) {
      if (!painted.size) queueMicrotask(sendPixels);
      painted.add(node);
    },
    close() {
      hostClosed = true;
    },
  };
}

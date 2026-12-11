import type { AppFrame } from "../protocol/messages.ts";
import type { HostElement } from "./host-node.ts";

/** Input to a trusted, application-installed renderer. No nested GPUiJS document is exposed. */
export type IframeSource = Readonly<{ kind: "url"; url: string } | { kind: "srcdoc"; html: string }>;
export type IframeViewport = Readonly<{ width: number; height: number; devicePixelRatio: number }>;
export type IframePixels = Readonly<{ width: number; height: number; data: Uint8Array | Uint8ClampedArray }>;

export interface IframeOutput {
  /** Aborted on navigation, detachment, unregister or window close. */
  readonly signal: AbortSignal;
  /** Submit bounded, straight-alpha RGBA bytes, top row first. GPUiJS copies the bytes. */
  present(frame: IframePixels): boolean;
  /** Report a failed session, releasing it and clearing its last pixels. */
  fail(): void;
}

export interface IframeSession {
  resize?(viewport: IframeViewport): void;
  dispose(): void;
}

export interface IframeProvider {
  /** Required, deny-by-default gate for the initial source. Re-check navigations in the engine. */
  allows(source: IframeSource): boolean;
  open(request: Readonly<{ source: IframeSource; viewport: IframeViewport }>, output: IframeOutput): IframeSession | Promise<IframeSession>;
}

const PROVIDER_ATTRIBUTE = "data-gpuijs-iframe-provider";
const MAX_EDGE = 4096;
const MAX_FRAME_BYTES = 16 * 1024 * 1024;
// These request browser security or permission semantics the pixel adapter cannot enforce.
const BROWSER_POLICY_ATTRIBUTES = new Set(["sandbox", "allow", "allowfullscreen", "allowpaymentrequest",
  "csp", "credentialless", "referrerpolicy", "browsingtopics"]);
const EMPTY_FRAME = { width: 1, height: 1, data: new Uint8Array(4) };
const providers = new Map<string, IframeProvider>();
const listeners = new Set<(name: string) => void>();

/** Registers an opt-in frame provider for this app. No provider or network access is installed by default. */
export function registerIframeProvider(name: string, provider: IframeProvider): () => void {
  if (!/^[a-z][a-z0-9_-]{0,63}$/.test(name)) throw new TypeError("Invalid iframe provider name");
  if (typeof provider?.allows !== "function" || typeof provider?.open !== "function") throw new TypeError("Invalid iframe provider");
  if (providers.has(name)) throw new Error(`Iframe provider '${name}' is already registered`);
  const entry = { allows: provider.allows.bind(provider), open: provider.open.bind(provider) };
  providers.set(name, entry);
  for (const notify of listeners) notify(name);
  return () => {
    if (providers.get(name) !== entry) return;
    providers.delete(name);
    for (const notify of listeners) notify(name);
  };
}

function rawSource(node: HostElement): IframeSource | null {
  if (node.getAttributeNames().some((name) => BROWSER_POLICY_ATTRIBUTES.has(name.toLowerCase()) && node.hasAttribute(name))) return null;
  const html = node.getAttribute("srcdoc");
  if (html !== null) return { kind: "srcdoc", html };
  const url = node.getAttribute("src");
  return url ? { kind: "url", url } : null;
}

function sourceFor(raw: IframeSource | null): IframeSource | null {
  if (!raw || raw.kind === "srcdoc") return raw && Object.freeze(raw);
  try {
    // No app-local file reads, custom protocols, implicit loopback base, or URL credentials.
    const url = new URL(raw.url);
    if ((url.protocol === "http:" || url.protocol === "https:") && !url.username && !url.password) {
      return Object.freeze({ kind: "url", url: url.href });
    }
  } catch { /* No usable source. */ }
  return null;
}

const sourceKey = (source: IframeSource | null) =>
  source?.kind === "url" ? `url:${source.url}` : source ? `srcdoc:${source.html}` : "";

function size(value: number, fallback: number): number {
  return Number.isFinite(value) && value >= 0 ? Math.min(MAX_EDGE, value) : fallback;
}

function initialViewport(node: HostElement): IframeViewport {
  const attr = (name: string, fallback: number) => size(Number.parseInt(node.getAttribute(name) ?? "", 10), fallback);
  return Object.freeze({ width: attr("width", 300), height: attr("height", 150), devicePixelRatio: 1 });
}

function copyPixels(frame: IframePixels): IframePixels | null {
  const { width, height, data } = frame ?? {};
  if (!Number.isInteger(width) || width < 1 || width > MAX_EDGE
    || !Number.isInteger(height) || height < 1 || height > MAX_EDGE
    || !(data instanceof Uint8Array || data instanceof Uint8ClampedArray)
    || data.byteLength > MAX_FRAME_BYTES || data.byteLength !== width * height * 4) return null;
  return { width, height, data: new Uint8Array(data) };
}

interface FrameState {
  readonly name: string;
  readonly provider?: IframeProvider;
  readonly key: string;
  readonly abort: AbortController;
  viewport: IframeViewport;
  session?: IframeSession;
  unwatch?: () => void;
  stopped?: boolean;
}

interface FrameHooks {
  connected(node: HostElement): boolean;
  live(node: HostElement): node is HostElement & { hid: number };
  flush(): void;
  send(frame: AppFrame): void;
  watch(node: HostElement, resize: (viewport: IframeViewport) => void): () => void;
  event(node: HostElement, type: "load" | "error"): void;
}

/** One renderer manages only the explicitly named iframes mounted in its own window. */
export function createIframeFrames({ connected, live, flush, send, watch, event }: FrameHooks) {
  let closed = false;
  const states = new Map<HostElement, FrameState>();
  const roots = new Set<HostElement>();
  const frameAncestors = new WeakSet<HostElement>();
  const mayContainFrames = (node: HostElement) => node.tag === "iframe" || frameAncestors.has(node);
  const updates = new Set<HostElement>();
  const painted = new Set<HostElement>();
  const frames = new Map<HostElement, { pixels: IframePixels; state: FrameState }>();
  const clears = new Set<HostElement>();
  let updatePending = false;
  let framePending = false;

  const authorized = (node: HostElement, state: FrameState) => !closed && states.get(node) === state
    && !state.stopped && connected(node) && node.getAttribute(PROVIDER_ATTRIBUTE) === state.name
    && providers.get(state.name) === state.provider && sourceKey(rawSource(node)) === state.key;

  function scheduleFrames() {
    if (framePending) return;
    framePending = true;
    queueMicrotask(() => {
      framePending = false;
      if (closed) return;
      const batch = new Map(frames);
      const pendingClears = new Set(clears);
      const targets = new Set([...pendingClears, ...batch.keys()]);
      frames.clear();
      clears.clear();
      flush();
      for (const target of targets) {
        if (!live(target)) continue;
        const frame = batch.get(target);
        if (frame && authorized(target, frame.state)) {
          send({ t: "pixels", id: target.hid, ...frame.pixels });
          if (!painted.has(target)) {
            painted.add(target);
            event(target, "load");
          }
        } else if (pendingClears.has(target)) {
          send({ t: "pixels", id: target.hid, ...EMPTY_FRAME });
        }
      }
    });
  }

  function dispose(session?: IframeSession) {
    try { session?.dispose(); } catch { /* The renderer must stay usable if a provider throws. */ }
  }

  function stop(node: HostElement, state: FrameState) {
    if (state.stopped) return;
    state.stopped = true;
    const hadPixels = painted.delete(node);
    if (frames.get(node)?.state === state) frames.delete(node);
    state.abort.abort();
    dispose(state.session);
    state.session = undefined;
    state.unwatch?.();
    // A submitted replacement can still fail before the flush. Keep the old
    // surface's clear until an authorized new frame actually reaches the host.
    if (!closed && hadPixels && live(node)) {
      clears.add(node);
      scheduleFrames();
    }
  }

  function start(node: HostElement, state: FrameState, source: IframeSource) {
    const provider = state.provider;
    if (!provider) return;
    const fail = () => {
      if (!authorized(node, state)) return;
      stop(node, state);
      event(node, "error");
    };
    try {
      if (provider.allows(source) !== true || !authorized(node, state)) return;
      state.unwatch = watch(node, (viewport) => {
        if (!authorized(node, state)) return;
        if (state.viewport.width === viewport.width && state.viewport.height === viewport.height
          && state.viewport.devicePixelRatio === viewport.devicePixelRatio) return;
        state.viewport = viewport;
        try { state.session?.resize?.(viewport); } catch { fail(); }
      });
      const viewport = state.viewport;
      const result = provider.open(Object.freeze({ source, viewport }), {
        signal: state.abort.signal,
        present(frame) {
          if (!authorized(node, state)) return false;
          const pixels = copyPixels(frame);
          if (!pixels) return false;
          frames.set(node, { pixels, state });
          scheduleFrames();
          return true;
        },
        fail,
      });
      Promise.resolve(result).then((session) => {
        if (!authorized(node, state)) {
          dispose(session);
          return;
        }
        if (!session || typeof session.dispose !== "function") return fail();
        state.session = session;
        if (viewport !== state.viewport) state.session.resize?.(state.viewport);
      }).catch(fail);
    } catch { fail(); }
  }

  // A registration can be added after mounting. Subscribe only while this window tracks named iframes.
  const registryChanged = (name: string) => {
    for (const [node, state] of states) if (state.name === name) schedule(updates, node);
  };

  function sync(node: HostElement) {
    const previous = states.get(node);
    const name = connected(node) && node.getAttribute(PROVIDER_ATTRIBUTE);
    if (!name) {
      if (previous) {
        stop(node, previous);
        states.delete(node);
        if (states.size === 0) listeners.delete(registryChanged);
      }
      if (!live(node)) painted.delete(node);
      return;
    }
    const provider = providers.get(name);
    const raw = provider ? rawSource(node) : null;
    const key = sourceKey(raw);
    if (previous && name === previous.name && provider === previous.provider && key === previous.key) return;
    if (previous) stop(node, previous);
    const state = { name, provider, key, abort: new AbortController(), viewport: initialViewport(node) };
    states.set(node, state);
    listeners.add(registryChanged);
    const source = sourceFor(raw);
    if (source) start(node, state, source);
  }

  function schedule(set: Set<HostElement>, node: HostElement) {
    if (closed) return;
    set.add(node);
    if (updatePending) return;
    updatePending = true;
    queueMicrotask(() => {
      updatePending = false;
      if (closed) return;
      const visited = new Set<HostElement>();
      function visit(node: HostElement) {
        if (!mayContainFrames(node) || visited.has(node)) return;
        visited.add(node);
        if (node.tag === "iframe") updates.add(node);
        node.kids?.forEach(visit);
      }
      const pendingRoots = [...roots];
      roots.clear();
      pendingRoots.forEach(visit);
      const pendingUpdates = [...updates];
      updates.clear();
      pendingUpdates.forEach(sync);
    });
  }

  return {
    // Called on whole subtrees (also catches static iframes nested in React fragments or templates).
    tree(node: HostElement) {
      if (!mayContainFrames(node)) return;
      for (let parent = node.parent; parent && !frameAncestors.has(parent); parent = parent.parent) frameAncestors.add(parent);
      schedule(roots, node);
    },
    changed(node: HostElement) {
      if (node.tag === "iframe" && (states.has(node) || node.getAttribute(PROVIDER_ATTRIBUTE))) schedule(updates, node);
    },
    close() {
      closed = true;
      listeners.delete(registryChanged);
      for (const [node, state] of states) stop(node, state);
      states.clear();
      roots.clear();
      updates.clear();
      frames.clear();
      clears.clear();
      painted.clear();
    },
  };
}

import type { InspectedMedia } from "../protocol/messages.ts";

type Inspect = (query: string) => InspectedMedia | null;
type Listener = EventListenerOrEventListenerObject;
type ChangeHandler = (this: MediaQueryList, event: MediaQueryListEvent) => unknown;

interface ViewportQueries {
  cache: Map<string, InspectedMedia>;
  listeners: Set<WeakRef<QueryList>>;
}

const viewports = new WeakMap<object, ViewportQueries>();
const collected = new FinalizationRegistry<{ listeners: ViewportQueries["listeners"]; reference: WeakRef<QueryList> }>(
  ({ listeners, reference }) => listeners.delete(reference),
);

class QueryList extends EventTarget {
  #handler: ChangeHandler | null = null;
  #lastMatch: boolean | undefined;
  readonly #handleChange = (event: Event) =>
    this.#handler?.call(this as unknown as MediaQueryList, event as MediaQueryListEvent);

  constructor(readonly read: () => InspectedMedia, readonly listeners: ViewportQueries["listeners"]) {
    super();
  }

  get media() { return this.read().media; }
  get matches() { return this.read().matches; }
  get onchange() { return this.#handler; }
  set onchange(handler: ChangeHandler | null) {
    this.#handler = typeof handler === "function" ? handler : null;
    if (this.#handler) this.addEventListener("change", this.#handleChange);
    else this.removeEventListener("change", this.#handleChange);
  }

  override addEventListener(type: string, listener: Listener | null, options?: boolean | AddEventListenerOptions) {
    super.addEventListener(type, listener, options);
    if (type !== "change" || !listener || this.#lastMatch !== undefined) return;
    this.#lastMatch = this.matches;
    const reference = new WeakRef(this);
    this.listeners.add(reference);
    collected.register(this, { listeners: this.listeners, reference });
  }

  addListener(listener: EventListener | null) { this.addEventListener("change", listener); }
  removeListener(listener: EventListener | null) { this.removeEventListener("change", listener); }

  refresh() {
    const { media, matches } = this.read();
    if (this.#lastMatch === matches) return;
    this.#lastMatch = matches;
    this.dispatchEvent(new MediaQueryListChange("change", { media, matches }));
  }
}

export class MediaQueryListChange extends Event {
  readonly media: string;
  readonly matches: boolean;

  constructor(type: string, init: MediaQueryListEventInit = {}) {
    super(type, init);
    this.media = init.media ?? "";
    this.matches = Boolean(init.matches);
  }
}

export function createMediaQueryList(root: object, media: string, inspect: Inspect, dark: () => boolean) {
  let viewport = viewports.get(root);
  if (!viewport) viewports.set(root, viewport = { cache: new Map(), listeners: new Set() });
  const { cache, listeners } = viewport;
  const query = String(media).trim().replace(/^@media\s+/i, "");
  const staticScheme = /^\(prefers-color-scheme:\s*(dark|light)\)$/i.exec(query)?.[1].toLowerCase();
  const inspectOrFallback = () => {
    const result = cache.get(query) ?? inspect(query);
    if (result) {
      // Short-lived queries (for example, from an animation) must not grow the cache indefinitely.
      if (!cache.has(query)) {
        if (cache.size >= 128) cache.clear();
        cache.set(query, result);
      }
      return result;
    }
    const matches = staticScheme
      ? (staticScheme === "dark") === dark()
      : /^(?:all|screen|\((?:any-)?(?:pointer:\s*fine|hover:\s*hover)\))?$/i.test(query);
    return { media: query, matches };
  };
  return new QueryList(inspectOrFallback, listeners);
}

export function refreshMediaQueries(root: object): void {
  const viewport = viewports.get(root);
  if (!viewport) return;
  viewport.cache.clear();
  for (const reference of [...viewport.listeners]) {
    const list = reference.deref();
    if (list) list.refresh();
    else viewport.listeners.delete(reference);
  }
}

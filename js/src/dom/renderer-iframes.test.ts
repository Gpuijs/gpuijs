import { expect, test } from "bun:test";
import { captureRender as setup, h, waitForRender as tick } from "../../test-fixtures.ts";
import { hostId, isFrame, lastWireProps, opsOf } from "../../test-validation.ts";
import { registerIframeProvider, type IframeOutput, type IframeProvider, type IframeSession } from "../adapters/index.ts";
import type { HostElement } from "./host-node.ts";

const named = (name: string) => ({ "data-gpuijs-iframe-provider": name });
const rgba = (red = 37) => ({ width: 1, height: 1, data: new Uint8Array([red, 2, 9, 255]) });
const windowOf = (r: ReturnType<typeof setup>["r"]) => r.body;

async function waitForIframe(description: string, complete: () => boolean) {
  const deadline = performance.now() + 2000;
  while (!complete() && performance.now() < deadline) await Bun.sleep(5);
  if (!complete()) throw new Error(`Timed out waiting for ${description}`);
}

test("an ordinary iframe, even with a registered provider and src, never fetches or presents", async () => {
  let requests = 0;
  let opened = 0;
  let loaded = 0;
  const service = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => {
    requests++;
    return new Response("<p>private fixture</p>");
  } });
  const unregister = registerIframeProvider("inert", {
    allows: () => true,
    open() { opened++; return { dispose() {} }; },
  });
  let plain!: HostElement;
  let missing!: HostElement;
  const { r, sent } = setup(h("div", null,
    h("iframe", { src: service.url.href, onLoad: () => loaded++, ref: (n) => { plain = n; } }),
    h("iframe", { ...named("not-registered"), src: service.url.href, ref: (n) => { missing = n; } }),
  ));
  try {
    await tick();
    expect(plain.getAttribute("src")).toBe(service.url.href);
    expect(lastWireProps(opsOf(sent), hostId(plain))).not.toHaveProperty("src");
    expect(lastWireProps(opsOf(sent), hostId(missing))).not.toHaveProperty("src");
    expect(sent.filter(isFrame("pixels"))).toEqual([]);
    expect([requests, opened, loaded]).toEqual([0, 0, 0]);
  } finally {
    r.close();
    unregister();
    service.stop(true);
  }
});

test("registered providers receive an approved source, resize, present copied pixels and clear on unregister", async () => {
  const log: unknown[] = [];
  let output!: IframeOutput;
  let node!: HostElement;
  const original = rgba();
  const doc = "<main>preview</main>";
  const { r, sent } = setup(h("div", null, h("iframe", {
    ...named("preview"), src: "https://example.invalid/unused", srcDoc: doc, width: 50, height: 47,
    onLoad: (event) => log.push(["load", event.target === node]), ref: (n) => { if (n) node = n; },
  })));
  const provider: IframeProvider = {
    allows(source) {
      log.push(["allowed", source]);
      return source.kind === "srcdoc" && source.html === doc;
    },
    open(request, next) {
      output = next;
      log.push(["open", request]);
      expect(next.present({ ...rgba(), width: -1 })).toBe(false);
      expect(next.present({ width: 4096, height: 4096, data: new Uint8Array() })).toBe(false);
      expect(next.present(original)).toBe(true);
      original.data.fill(0);
      return {
        resize: (viewport) => log.push(["resize", viewport]),
        dispose: () => log.push("disposed"),
      };
    },
  };
  let release = () => {};
  try {
    await tick();
    expect(node.getAttribute("srcdoc")).toBe(doc);
    expect(sent.filter(isFrame("pixels"))).toEqual([]);
    expect(log).toEqual([]);
    release = registerIframeProvider("preview", provider);
    expect(() => registerIframeProvider("preview", provider)).toThrow("already registered");
    await tick();
    expect(log).toEqual([
      ["allowed", { kind: "srcdoc", html: doc }],
      ["open", { source: { kind: "srcdoc", html: doc }, viewport: { width: 50, height: 47, devicePixelRatio: 1 } }],
      ["load", true],
    ]);
    expect(lastWireProps(opsOf(sent), hostId(node))?.attrs).not.toHaveProperty("srcdoc");
    expect(lastWireProps(opsOf(sent), hostId(node))).toMatchObject({ measure: true });
    expect(sent.filter(isFrame("pixels")).map((msg) => [...msg.data])).toEqual([[37, 2, 9, 255]]);
    // The first native report confirms the initial viewport; do not resize the provider twice.
    r.dispatch({ type: "resize", id: node.hid, rect: { x: 3, y: 5, width: 52, height: 49, border: [1, 1, 1, 1], scale: 1 } });
    expect(log.at(-1)).toEqual(["load", true]);
    r.dispatch({ type: "resize", id: node.hid, rect: { x: 3, y: 5, width: 60, height: 40, border: [1, 1, 1, 1], scale: 2 } });
    expect(log.at(-1)).toEqual(["resize", { width: 58, height: 38, devicePixelRatio: 2 }]);
    r.dispatch({ type: "resize", id: node.hid, rect: { x: 3, y: 5, width: 60, height: 40, border: [1, 1, 1, 1], scale: 3 } });
    expect(log.at(-1)).toEqual(["resize", { width: 58, height: 38, devicePixelRatio: 3 }]);
    output.present(rgba(70));
    output.present(rgba(80));
    await tick();
    expect(sent.filter(isFrame("pixels")).map((msg) => [...msg.data])).toEqual([[37, 2, 9, 255], [80, 2, 9, 255]]);
    expect(log.filter(x => Array.isArray(x) && x[0] === "load")).toHaveLength(1);
    release();
    expect(output.present(rgba())).toBe(false);
    await tick();
    expect(output.signal.aborted).toBe(true);
    expect(log.at(-1)).toBe("disposed");
    expect(sent.filter(isFrame("pixels")).at(-1)?.data).toEqual(new Uint8Array(4));
  } finally {
    r.close();
    release();
  }
});

test("property and attribute updates close old providers; pending starts cannot paint or leak", async () => {
  const opened: { url: string; output: IframeOutput; finish?: (session: IframeSession) => void }[] = [];
  const stopped: string[] = [];
  let frame!: HostElement;
  let loaded = 0;
  const track = (name: string) => ({ dispose: () => stopped.push(name) });
  const unregister = registerIframeProvider("async", {
    allows: (source) => source.kind === "url" && new URL(source.url).hostname === "allowed.invalid",
    open({ source }, output) {
      if (source.kind !== "url") throw new Error("Unexpected source");
      const entry = { url: source.url, output };
      opened.push(entry);
      return new Promise<IframeSession>((finish) => Object.assign(entry, { finish }));
    },
  });

  const props = {
    ...named("async"), ref: (node: HostElement) => { if (node) frame = node; }, onLoad: () => loaded++,
  };
  const { r, sent } = setup(h("section", null, h("iframe", { ...props, src: "https://allowed.invalid/one" })));
  try {
    await tick();
    expect(opened.map(({ url }) => url)).toEqual(["https://allowed.invalid/one"]);
    (frame as unknown as HTMLIFrameElement).src = "https://allowed.invalid/two";
    expect(opened[0].output.present(rgba())).toBe(false); // no commit/microtask needed to invalidate
    await tick();
    expect(opened[0].output.signal.aborted).toBe(true);
    opened[0].finish?.(track("one"));
    opened[1].finish?.(track("two"));
    expect(opened[1].output.present(rgba(60))).toBe(true);
    await tick();
    expect(stopped).toEqual(["one"]);
    expect(loaded).toBe(1);

    r.render(h("section", null, h("iframe", { ...props, src: "https://allowed.invalid/three" })));
    await tick();
    expect(opened.map(({ url }) => url.split("/").pop())).toEqual(["one", "two", "three"]);
    expect(stopped).toEqual(["one", "two"]);
    r.render(null);
    await tick();
    opened[2].finish?.(track("three"));
    await tick();
    expect(opened[2].output.signal.aborted).toBe(true);
    expect(opened[2].output.present(rgba(70))).toBe(false);
    expect(stopped).toEqual(["one", "two", "three"]);
    expect(sent.filter(isFrame("pixels")).map((msg) => [...msg.data])).toEqual([[60, 2, 9, 255], [0, 0, 0, 0]]);
  } finally {
    r.close();
    unregister();
  }
});

test("URL policy, browser-only sandbox attributes, detached nodes and window close are fail-closed", async () => {
  const checked: string[] = [];
  const output: IframeOutput[] = [];
  let stop = 0;
  let errors = 0;
  const unregister = registerIframeProvider("policy", {
    allows(source) {
      if (source.kind !== "url") return false;
      checked.push(source.url);
      return new URL(source.url).hostname === "allowed.invalid";
    },
    open(_request, sink) {
      output.push(sink);
      return { dispose: () => stop++ };
    },
  });
  const { r } = setup(h("main", null,
    h("iframe", { ...named("policy"), src: "file:///dev/null" }),
    h("iframe", { ...named("policy"), src: "https://name:pass@allowed.invalid/site" }),
    h("iframe", { ...named("policy"), src: "/relative" }),
    h("iframe", { ...named("policy"), src: "https://denied.invalid" }),
    h("iframe", { ...named("policy"), src: "https://allowed.invalid/blocked", sandbox: "" }),
    h("iframe", { ...named("policy"), src: "https://allowed.invalid/case", SANDBOX: "" }),
    h("iframe", { ...named("policy"), src: "https://allowed.invalid/permissions", allowFullScreen: true }),
  ));
  try {
    await tick();
    expect(checked).toEqual(["https://denied.invalid/"]);
    expect(output).toHaveLength(0);

    const container = r.createElement("div");
    const child = r.createElement("iframe");
    child.setAttribute("data-gpuijs-iframe-provider", "policy");
    child.setAttribute("src", "https://allowed.invalid/native");
    const iframe = child as unknown as HTMLIFrameElement;
    iframe.width = "280";
    iframe.height = "106";
    expect([child.getAttribute("width"), child.getAttribute("height")]).toEqual(["280", "106"]);
    child.addEventListener("error", () => errors++);
    container.append(child);
    await tick();
    expect(output).toHaveLength(0);
    windowOf(r).append(container);
    await tick();
    expect(output).toHaveLength(1);
    output[0].fail();
    expect(errors).toBe(1);
    expect(output[0].signal.aborted).toBe(true);
    expect(stop).toBe(1);

    container.remove();
    await tick();
    windowOf(r).append(container);
    await tick();
    expect(output).toHaveLength(2);
    r.close();
    expect(output[1].signal.aborted).toBe(true);
    expect(output[1].present(rgba())).toBe(false);
    expect(stop).toBe(2);
  } finally {
    r.close();
    unregister();
  }
});

test("a replacement that fails before its first flush clears the last session's pixels", async () => {
  let node!: HostElement;
  const seen: string[] = [];
  const sinks: IframeOutput[] = [];
  const unregister = registerIframeProvider("clear-on-failure", {
    allows: (source) => source.kind === "srcdoc",
    open({ source }, sink) {
      if (source.kind !== "srcdoc") throw new Error("Unexpected source");
      sinks.push(sink);
      sink.present(rgba(80));
      if (source.html === "next") sink.fail();
      return { dispose: () => seen.push("dispose:" + source.html) };
    },
  });
  const { r, sent } = setup(h("iframe", {
    ...named("clear-on-failure"), srcDoc: "first",
    ref: (n) => { if (n) node = n; }, onLoad: () => seen.push("load"), onError: () => seen.push("error"),
  }));
  try {
    await waitForIframe("first session paint", () => seen.includes("load"));
    expect(seen).toEqual(["load"]);
    (node as unknown as HTMLIFrameElement).srcdoc = "next";
    await waitForIframe("failed session disposal and clear", () => seen.includes("dispose:next") && sent.filter(isFrame("pixels")).length >= 2);
    expect(seen).toEqual(["load", "dispose:first", "error", "dispose:next"]);
    expect(sinks.every((s) => s.signal.aborted)).toBe(true);
    expect(sent.filter(isFrame("pixels")).map(({ data }) => [...data])).toEqual([[80, 2, 9, 255], [0, 0, 0, 0]]);
  } finally {
    r.close();
    unregister();
  }
});

test("window renderers and replaced registry entries cannot receive each other's pixels", async () => {
  const sinks = { one: [] as IframeOutput[], two: [] as IframeOutput[] };
  let disposed = 0;
  const provider: IframeProvider = {
    allows: (source) => source.kind === "srcdoc" && (source.html === "one" || source.html === "two"),
    open({ source }, sink) {
      if (source.kind !== "srcdoc" || (source.html !== "one" && source.html !== "two")) throw new Error("Unexpected source");
      sinks[source.html].push(sink);
      return { dispose: () => disposed++ };
    },
  };
  const release = registerIframeProvider("multi-frame", provider);
  const one = setup(h("iframe", { ...named("multi-frame"), srcDoc: "one" }));
  const two = setup(h("iframe", { ...named("multi-frame"), srcDoc: "two" }));
  const colors = ({ sent }: typeof one) => sent.filter(isFrame("pixels")).map(({ data }) => data[0]);
  let releaseNew = () => {};
  try {
    await waitForIframe("both independent renderer sessions", () => sinks.one.length >= 1 && sinks.two.length >= 1);
    expect([sinks.one.length, sinks.two.length]).toEqual([1, 1]);
    expect(sinks.one[0].present(rgba(31))).toBe(true);
    expect(sinks.two[0].present(rgba(32))).toBe(true);
    await waitForIframe("a frame in each renderer", () => colors(one).length >= 1 && colors(two).length >= 1);
    expect(colors(one)).toEqual([31]);
    expect(colors(two)).toEqual([32]);

    expect(sinks.one[0].present(rgba(90))).toBe(true);
    one.r.close();
    expect(sinks.one[0].signal.aborted).toBe(true);
    expect(sinks.two[0].signal.aborted).toBe(false);
    expect(sinks.one[0].present(rgba(99))).toBe(false);
    await Promise.resolve(); // Drain the already queued frame flush for the closed window.
    expect(colors(one)).toEqual([31]);

    release();
    releaseNew = registerIframeProvider("multi-frame", provider);
    release(); // Obsolete release handles must never delete a replacement.
    expect(sinks.two[0].present(rgba(91))).toBe(false);
    await waitForIframe("replacement session and old-image clear", () => sinks.two.length >= 2 && colors(two).length >= 2);
    expect([sinks.one.length, sinks.two.length]).toEqual([1, 2]);
    expect(sinks.two[0].signal.aborted).toBe(true);
    expect(sinks.two[1].present(rgba(33))).toBe(true);
    await waitForIframe("replacement frame", () => colors(two).length >= 3);
    expect(colors(two)).toEqual([32, 0, 33]);
    expect(disposed).toBe(2);
  } finally {
    one.r.close();
    two.r.close();
    release();
    releaseNew();
  }
});

test("changing sandbox policy or removing srcdoc aborts without trying a denied remote source", async () => {
  const allowed = "<p>local fixture</p>";
  let requests = 0;
  let approvals = 0;
  const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => {
    requests++;
    return new Response("<p>Do not load</p>");
  } });
  const sources: IframeOutput[] = [];
  const release = registerIframeProvider("mutating-policy", {
    allows(source) {
      approvals++;
      return source.kind === "srcdoc" && source.html === allowed;
    },
    open(_request, sink) {
      sources.push(sink);
      sink.present(rgba(95));
      return { dispose() {} };
    },
  });
  let frame!: HostElement;
  const { r, sent } = setup(h("iframe", {
    ...named("mutating-policy"), src: server.url.href, srcDoc: allowed,
    ref: (n) => { if (n) frame = n; },
  }));
  try {
    await waitForIframe("initial sandbox fixture paint", () => sent.filter(isFrame("pixels")).length >= 1);
    expect(sources).toHaveLength(1);
    frame.setAttribute("sandbox", "");
    expect(sources[0].present(rgba())).toBe(false);
    await waitForIframe("sandbox clear", () => sent.filter(isFrame("pixels")).length >= 2);
    expect(sources[0].signal.aborted).toBe(true);
    expect(sent.filter(isFrame("pixels")).map(({ data }) => data[0])).toEqual([95, 0]);
    expect(approvals).toBe(1);

    frame.removeAttribute("sandbox");
    await waitForIframe("paint after removing sandbox attribute", () => sent.filter(isFrame("pixels")).length >= 3);
    expect(sources).toHaveLength(2);
    frame.removeAttribute("srcdoc"); // Provider rejects the otherwise valid loopback src.
    expect(sources[1].present(rgba())).toBe(false);
    await waitForIframe("denied fallback clear", () => sent.filter(isFrame("pixels")).length >= 4);
    expect(sources[1].signal.aborted).toBe(true);
    expect(approvals).toBe(3);
    expect(requests).toBe(0);
    expect(sent.filter(isFrame("pixels")).map(({ data }) => data[0])).toEqual([95, 0, 95, 0]);
  } finally {
    r.close();
    release();
    server.stop(true);
  }
});

test("rejected async opens notify only the current iframe session", async () => {
  const opens: { sink: IframeOutput; reject: (error: Error) => void }[] = [];
  const release = registerIframeProvider("reject-async", {
    allows: () => true,
    open(_request, sink) {
      return new Promise((_resolve, reject) => { opens.push({ sink, reject }); });
    },
  });
  let frame!: HostElement;
  let errors = 0;
  let loads = 0;
  const { r, sent } = setup(h("iframe", {
    ...named("reject-async"), srcDoc: "one", ref: (n) => { if (n) frame = n; },
    onError: () => errors++, onLoad: () => loads++,
  }));
  try {
    await waitForIframe("initial async open", () => opens.length >= 1);
    expect(opens).toHaveLength(1);
    expect(opens[0].sink.present(rgba(50))).toBe(true);
    frame.setAttribute("srcdoc", "two");
    await waitForIframe("new async open", () => opens.length >= 2);
    opens[0].reject(new Error("obsolete navigation"));
    await Bun.sleep(0); // Run the obsolete rejection handlers before reading event counts.
    expect([errors, loads]).toEqual([0, 0]);
    expect(opens).toHaveLength(2);
    expect(opens[0].sink.signal.aborted).toBe(true);

    opens[1].reject(new Error("current navigation"));
    await waitForIframe("current open rejection", () => errors >= 1);
    expect([errors, loads]).toEqual([1, 0]);
    expect(opens[1].sink.signal.aborted).toBe(true);
    expect(opens[1].sink.present(rgba())).toBe(false);
    opens[1].sink.fail();
    expect(errors).toBe(1);
    expect(sent.filter(isFrame("pixels"))).toEqual([]);
  } finally {
    r.close();
    release();
  }
});

test("a synchronous provider exception aborts its pending frame and allows a new navigation", async () => {
  const sinks: IframeOutput[] = [];
  const seen: string[] = [];
  const release = registerIframeProvider("throw-sync", {
    allows: (source) => source.kind === "srcdoc",
    open({ source }, sink) {
      sinks.push(sink);
      if (source.kind === "srcdoc" && source.html === "broken") {
        sink.present(rgba(50));
        throw new Error("provider failed before returning a session");
      }
      sink.present(rgba(60));
      return { dispose: () => seen.push("dispose") };
    },
  });
  let frame!: HostElement;
  const { r, sent } = setup(h("iframe", {
    ...named("throw-sync"), srcDoc: "broken", ref: (n) => { if (n) frame = n; },
    onError: () => seen.push("error"), onLoad: () => seen.push("load"),
  }));
  try {
    await waitForIframe("synchronous open error", () => seen.includes("error"));
    expect(sinks).toHaveLength(1);
    expect(sinks[0].signal.aborted).toBe(true);
    expect(sinks[0].present(rgba())).toBe(false);
    expect(seen).toEqual(["error"]);
    expect(sent.filter(isFrame("pixels"))).toEqual([]);

    frame.setAttribute("srcdoc", "recovery");
    await waitForIframe("first successful paint after failure", () => seen.includes("load"));
    expect(sinks).toHaveLength(2);
    expect(sinks[1].signal.aborted).toBe(false);
    expect(seen).toEqual(["error", "load"]);
    expect(sent.filter(isFrame("pixels")).map(({ data }) => [...data])).toEqual([[60, 2, 9, 255]]);
    r.close();
    expect(seen).toEqual(["error", "load", "dispose"]);
  } finally {
    r.close();
    release();
  }
});

test("pixel output enforces edge and byte bounds with no invalid presentation", async () => {
  let output!: IframeOutput;
  let loaded = 0;
  const release = registerIframeProvider("bitmap-bounds", {
    allows: () => true,
    open(_request, sink) {
      output = sink;
      return { dispose() {} };
    },
  });
  const { r, sent } = setup(h("iframe", {
    ...named("bitmap-bounds"), srcDoc: "pixel checks", onLoad: () => loaded++,
  }));
  try {
    await waitForIframe("bitmap provider open", () => Boolean(output));
    expect(output.present({ width: 4097, height: 1, data: new Uint8Array(4097 * 4) })).toBe(false);
    expect(output.present({ width: 4, height: 1.5, data: new Uint8Array(24) })).toBe(false);
    expect(output.present({ width: 16, height: 16, data: new Uint8Array(16 * 16 * 4 + 1) })).toBe(false);
    const data = new Uint8ClampedArray(4096 * 1025 * 4);
    expect(output.present({ width: 4096, height: 1025, data })).toBe(false);
    await Promise.resolve(); // If an invalid frame was accidentally queued, it would flush now.
    expect(loaded).toBe(0);
    expect(sent.filter(isFrame("pixels"))).toHaveLength(0);

    const limit = data.subarray(0, 4096 * 1024 * 4);
    limit[0] = 70;
    expect(output.present({ width: 4096, height: 1024, data: limit })).toBe(true);
    limit[0] = 0;
    await waitForIframe("accepted bitmap paint", () => loaded >= 1);
    expect(loaded).toBe(1);
    const [pixels] = sent.filter(isFrame("pixels"));
    expect([pixels.width, pixels.height, pixels.data.byteLength, pixels.data[0]]).toEqual([4096, 1024, 16 * 1024 * 1024, 70]);
  } finally {
    r.close();
    release();
  }
});

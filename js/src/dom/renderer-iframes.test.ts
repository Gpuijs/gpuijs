import { expect, test } from "bun:test";
import { captureRender as setup, h, waitForRender as tick } from "../../test-fixtures.ts";
import { hostId, isFrame, lastWireProps, opsOf } from "../../test-validation.ts";
import { registerIframeProvider, type IframeOutput, type IframeProvider, type IframeSession } from "../adapters/index.ts";
import type { HostElement } from "./host-node.ts";

const named = (name: string) => ({ "data-gpuijs-iframe-provider": name });
const rgba = (red = 37) => ({ width: 1, height: 1, data: new Uint8Array([red, 2, 9, 255]) });
const windowOf = (r: ReturnType<typeof setup>["r"]) => r.body;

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
    r.dispatch({ type: "resize", id: node.hid, rect: { x: 3, y: 5, width: 60, height: 40, border: [1, 1, 1, 1], scale: 2 } });
    expect(log.at(-1)).toEqual(["resize", { width: 58, height: 38, devicePixelRatio: 2 }]);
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

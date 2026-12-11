// From the repository root after cargo build:
//   target/debug/gpuijs examples/iframe-provider/main.ts
// To use an already-installed browser for this local fixture (nothing is installed):
//   GPUIJS_IFRAME_CHROME=/path/to/chrome target/debug/gpuijs examples/iframe-provider/main.ts
import "../../js/src/env/env.ts";
import { Window, registerIframeProvider, withWindow } from "../../js/src/adapters/index.ts";
import type { IframePixels, IframeViewport } from "../../js/src/adapters/index.ts";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { pathToFileURL } from "node:url";
import { decodePng } from "../../tools/png.ts";

const fixture = `<!doctype html><html><meta charset="utf-8"><title>Local preview</title>
<style>
  html { background:#0d9488; color:white; font: 18px system-ui; }
  body { margin:0; height:100dvh; display:grid; place-items:center; }
  strong { padding:14px 20px; border:2px solid white; border-radius:12px; }
</style><body><strong>HTML rendered by an external engine</strong></body></html>`;
const engine = process.env.GPUIJS_IFRAME_CHROME;
if (engine && !isAbsolute(engine)) throw new TypeError("GPUIJS_IFRAME_CHROME must name an absolute executable path");

function renderPattern(view: IframeViewport): IframePixels {
  const width = Math.max(1, Math.min(1000, Math.round(view.width * view.devicePixelRatio)));
  const height = Math.max(1, Math.min(500, Math.round(view.height * view.devicePixelRatio)));
  const data = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    // An intentional striped pattern lets the native screenshot check distinguish
    // provider output from the element's GPUI placeholder.
    const color = (x / width + y / height) < 0.9 ? [13, 148, 136] : [79, 70, 229];
    const at = (y * width + x) * 4;
    data[at] = color[0]; data[at + 1] = color[1]; data[at + 2] = color[2]; data[at + 3] = 255;
  }
  return { width, height, data };
}

async function renderLocalFixture(view: IframeViewport, signal: AbortSignal) {
  const width = Math.max(120, Math.min(1000, Math.round(view.width)));
  const height = Math.max(70, Math.min(600, Math.round(view.height)));
  const dir = await mkdtemp(join(tmpdir(), "gpuijs-frame-engine-"));
  try {
    signal.throwIfAborted();
    const input = join(dir, "fixture.html");
    await writeFile(input, fixture);
    const child = Bun.spawn([engine!, "--headless", "--disable-background-networking",
      "--no-first-run", "--no-default-browser-check", `--user-data-dir=${join(dir, "profile")}`,
      `--window-size=${width},${height}`, "--screenshot", pathToFileURL(input).href], {
      cwd: dir, stdin: "ignore", stdout: "ignore", stderr: "ignore",
      signal, timeout: 10_000,
    });
    if (await child.exited !== 0) throw new Error("The external engine failed");
    signal.throwIfAborted();
    return decodePng(await readFile(join(dir, "screenshot.png")));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

let unregister: (() => void) | undefined = registerIframeProvider("preview-demo", {
  allows: (source) => source.kind === "srcdoc" && source.html === fixture,
  open({ viewport }, output) {
    let generation = 0;
    let renderAbort: AbortController | undefined;
    const resize = (view: IframeViewport) => {
      const id = ++generation;
      renderAbort?.abort();
      if (!engine) {
        output.present(renderPattern(view));
        return;
      }
      renderAbort = new AbortController();
      const signal = AbortSignal.any([renderAbort.signal, output.signal]);
      void renderLocalFixture(view, signal).then((pixels) => {
        if (!signal.aborted && generation === id) output.present(pixels);
      }, () => {
        if (!signal.aborted && generation === id) output.fail();
      });
    };
    resize(viewport);
    return { resize, dispose: () => renderAbort?.abort() };
  },
});

const win = new Window({ width: 640, height: 300, title: "GPUiJS · Optional iframe provider" });
withWindow(win, () => {
  document.body.style.cssText = "margin:24px;color:#172033;background:#f5f7fa;font:14px system-ui;";
  const title = document.createElement("h2");
  title.textContent = "Optional iframe provider";
  document.body.append(title);
  const frames = document.createElement("div");
  frames.style.cssText = "display:flex;gap:18px;";
  for (const enabled of [false, true]) {
    const card = document.createElement("div");
    const label = document.createElement("p");
    label.textContent = !enabled ? "No provider" : engine ? "External HTML engine" : "Local pixel provider";
    const frame = document.createElement("iframe");
    frame.id = enabled ? "preview-on" : "preview-off";
    frame.width = "280";
    frame.height = "106";
    frame.style.cssText = "display:block;background:#dbe2eb;border-radius:8px;";
    frame.srcdoc = fixture;
    if (enabled) frame.setAttribute("data-gpuijs-iframe-provider", "preview-demo");
    frame.addEventListener("error", () => { label.textContent = "External engine failed"; });
    card.append(label, frame);
    frames.append(card);
  }
  document.body.append(frames);
  const disable = document.createElement("button");
  disable.textContent = "Unregister provider";
  disable.style.cssText = "margin-top:14px;padding:8px 12px;background:#e7ecf5;border-radius:6px;";
  disable.addEventListener("click", () => {
    unregister?.();
    unregister = undefined;
    disable.disabled = true;
  });
  document.body.append(disable);
});

import type { IframeOutput } from "../../../js/embedded-entry.ts";
import type { Bench } from "../../../tools/capture-frame.ts";
import { decodePng } from "../../../tools/png.ts";
import { equal, untilFrame, type Probe } from "./diagnostics.ts";

type Runtime = Pick<typeof import("../../../js/embedded-entry.ts"), "registerIframeProvider">;
type BenchCommands = Pick<Bench, "cmd">;
type Color = readonly [number, number, number, number];
const background = [239, 243, 248, 255] as const;
const red = [223, 53, 61, 255] as const;
const teal = [13, 148, 136, 255] as const;

function opts(node: HTMLElement, x: number) {
  node.style.cssText = `position:fixed;left:${x}px;top:22px;width:64px;height:48px;display:block;background:#eff3f8;z-index:999`;
  return node;
}

async function visiblePixels(bench: BenchCommands, path: string, points: ReadonlyArray<readonly [HTMLElement, Color]>, signal: AbortSignal) {
  const scale = devicePixelRatio;
  const samples = points.map(([el, color]) => {
    const { x, y, width, height } = el.getBoundingClientRect();
    if (width <= 0 || height <= 0) throw new Error("Surface fixture has no visible bounds");
    return { x: Math.floor((x + width / 2) * scale), y: Math.floor((y + height / 2) * scale), color };
  });
  let last: unknown;
  for (let i = 0; i < 20; i++) {
    await untilFrame(signal);
    const reply = await bench.cmd({ cmd: "screenshot", path }, 2000);
    if (!reply.screenshot) throw new Error(String(reply.error ?? "Native frame capture is unavailable"));
    const png = decodePng(new Uint8Array(await Bun.file(path).arrayBuffer()));
    const actual = samples.map(({ x, y }) => {
      const offset = (y * png.width + x) * 4;
      return Array.from(png.data.subarray(offset, offset + 4));
    });
    try {
      equal(actual, samples.map(({ color }) => [...color]));
      return;
    } catch (e) { last = e; }
  }
  throw last;
}

export function renderSurfaceProbes(runtime: Runtime, bench: BenchCommands, png: string): Probe[] {
  return [
    { name: "Surfaces · Canvas 2D draws DOM images and clears the presented bitmap", timeoutMs: 6500, async run(signal) {
      const canvas = document.createElement("canvas");
      canvas.width = 24;
      canvas.height = 16;
      const image = new Image();
      document.body.append(opts(canvas, 24));
      try {
        const ctx = canvas.getContext("2d");
        if (!ctx) throw new Error("No Canvas 2D context");
        const bitmap = document.createElement("canvas");
        bitmap.width = 2;
        bitmap.height = 2;
        const brush = bitmap.getContext("2d")!;
        brush.fillStyle = "#df353d";
        brush.fillRect(0, 0, 2, 2);
        image.src = bitmap.toDataURL();
        await image.decode();
        ctx.drawImage(image, 0, 0, 24, 16);
        await visiblePixels(bench, png, [[canvas, red]], signal);
        canvas.setAttribute("width", "24");
        equal(Array.from(ctx.getImageData(12, 8, 1, 1).data), [0, 0, 0, 0]);
        await visiblePixels(bench, png, [[canvas, background]], signal);
        ctx.fillStyle = "#df353d";
        ctx.fillRect(0, 0, 24, 16);
        await visiblePixels(bench, png, [[canvas, red]], signal);
        canvas.width = 0;
        await visiblePixels(bench, png, [[canvas, background]], signal);
      } finally { canvas.remove(); }
    } },
    { name: "Surfaces · iframe opt-in paints, and a native click unregisters and clears it", timeoutMs: 6500, async run(signal) {
      const source = "<p>trusted local fixture</p>";
      const off = document.createElement("iframe");
      const on = document.createElement("iframe");
      const button = document.createElement("button");
      for (const frame of [off, on]) {
        frame.srcdoc = source;
        frame.width = "64";
        frame.height = "48";
        frame.title = "Fixture";
      }
      opts(off, 24);
      opts(on, 104);
      opts(button, 184);
      button.textContent = "Detach";
      on.setAttribute("data-gpuijs-iframe-provider", "native-probe");
      let opens = 0;
      let disposes = 0;
      let loads = 0;
      let output: IframeOutput | undefined;
      off.addEventListener("load", () => { throw new Error("An unconfigured iframe loaded"); });
      on.addEventListener("load", () => loads++);
      const unregister = runtime.registerIframeProvider("native-probe", {
        allows: (input) => input.kind === "srcdoc" && input.html === source,
        open(_input, sink) {
          opens++;
          output = sink;
          if (!sink.present({ width: 2, height: 2, data: new Uint8Array([...teal, ...teal, ...teal, ...teal]) })) {
            throw new Error("The provider frame was not accepted");
          }
          return { dispose() { disposes++; } };
        },
      });
      button.addEventListener("click", unregister);
      document.body.append(off, on, button);
      try {
        await visiblePixels(bench, png, [[off, background], [on, teal]], signal);
        equal([opens, loads], [1, 1]);
        const rect = button.getBoundingClientRect();
        const reply = await bench.cmd({ cmd: "input", acknowledge: true, input: {
          kind: "click", x: rect.x + rect.width / 2, y: rect.y + rect.height / 2,
        } }, 3000);
        equal(reply.injected, true);
        await visiblePixels(bench, png, [[off, background], [on, background]], signal);
        equal([disposes, output?.signal.aborted], [1, true]);
        equal(output?.present({ width: 1, height: 1, data: new Uint8Array(teal) }), false);
      } finally {
        unregister();
        off.remove();
        on.remove();
        button.remove();
      }
    } },
  ];
}

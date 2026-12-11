import { expect, test } from "bun:test";
import { captureRender, h, waitForRender } from "../../test-fixtures.ts";
import { isFrame, requireFrame, requireOp, commitOps } from "../../test-validation.ts";
import type { HostElement } from "./host-node.ts";
import { CanvasNode, skia } from "../env/media.ts";

type Surface = HostElement & Pick<typeof CanvasNode, "getContext" | "toDataURL" | "toBlob">;
function context(canvas: HostElement) {
  const ctx = (canvas as Surface).getContext("2d");
  if (!ctx || !("fillRect" in ctx)) throw new Error("Expected Canvas 2D");
  return ctx;
}
const rgba = (ctx: ReturnType<typeof context>) => [...ctx.getImageData(0, 0, 1, 1).data];
const clear = [0, 0, 0, 0];
const red = [255, 0, 0, 255];

test("canvas width reflects attributes and immediately resets bitmap and context state", async () => {
  let canvas!: Surface;
  const ref = (node: HostElement) => { if (node) canvas = node as Surface; };
  const { r, sent } = captureRender(h("canvas", { width: 3, height: 1, ref }));
  await waitForRender();
  const ctx = context(canvas);
  ctx.fillStyle = "red";
  ctx.fillRect(0, 0, 1, 1);
  await waitForRender();
  expect(rgba(ctx)).toEqual(red);

  canvas.setAttribute("width", 5);
  expect(canvas.width).toBe(5);
  expect(canvas.pixels?.()?.width).toBe(5);
  expect(context(canvas)).toBe(ctx);
  expect(rgba(ctx)).toEqual(clear);
  expect(ctx.fillStyle).toBe("#000000");
  await waitForRender();
  expect(requireOp(commitOps(sent.at(-2)).at(-1), "set")[1].attrs?.width).toBe("5");
  expect(requireFrame(sent.at(-1), "pixels").width).toBe(5);

  ctx.fillStyle = "red";
  ctx.fillRect(0, 0, 1, 1);
  canvas.width = 5;
  expect(canvas.getAttribute("width")).toBe("5");
  expect(rgba(ctx)).toEqual(clear);
  canvas.removeAttribute("width");
  expect(canvas.width).toBe(300);
  expect(canvas.pixels?.()?.width).toBe(300);

  ctx.fillStyle = "red";
  ctx.fillRect(0, 0, 1, 1);
  r.render(h("canvas", { width: 7, height: 1, ref }));
  await waitForRender();
  expect(canvas.width).toBe(7);
  expect(canvas.pixels?.()?.width).toBe(7);
  expect(rgba(ctx)).toEqual(clear);
});

test("canvas encoders don't lock context mode, and a zero size clears any previously presented bitmap", async () => {
  let canvas!: Surface;
  const { sent } = captureRender(h("canvas", { width: 3, height: 1, ref: (node) => (canvas = node as Surface) }));
  await waitForRender();
  expect(canvas.toDataURL()).toStartWith("data:image/png;");
  expect(canvas.pixels?.()).toBeNull();
  const ctx = context(canvas);
  ctx.fillRect(0, 0, 1, 1);
  await waitForRender();
  expect(sent.filter(isFrame("pixels"))).toHaveLength(1);
  canvas.setAttribute("width", 0);
  expect(canvas.toDataURL()).toBe("data:,");
  expect(await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve))).toBeNull();
  await waitForRender();
  expect([...requireFrame(sent.at(-1), "pixels").data]).toEqual(clear);
});

test("drawImage and createPattern use already-loaded DOM images, whether mounted or detached", async () => {
  const bitmap = skia().createCanvas(1, 1);
  const source = bitmap.getContext("2d");
  source.fillStyle = "red";
  source.fillRect(0, 0, 1, 1);
  const src = bitmap.toDataURL();
  for (const mounted of [true, false]) {
    let canvas!: Surface;
    let img!: HostElement;
    let inLoad: number[] | undefined;
    const { sent } = captureRender(h("div", null,
      h("canvas", { width: 2, height: 1, ref: (node) => (canvas = node as Surface) }),
      mounted ? h("img", { ref: (node) => (img = node) }) : null,
    ));
    await waitForRender();
    const ctx = context(canvas);
    if (!mounted) img = canvas.dom.createElement("img");
    img.addEventListener("load", () => {
      ctx.drawImage(img as unknown as HTMLImageElement, 0, 0);
      inLoad = rgba(ctx);
    });
    img.setAttribute("src", src);
    // Synchronously decoding/compositing a source should not use stale pixels while it loads.
    ctx.drawImage(img as unknown as HTMLImageElement, 0, 0);
    expect(rgba(ctx)).toEqual(clear);
    await (img as unknown as HTMLImageElement).decode();
    expect(inLoad).toEqual(red);
    const pattern = ctx.createPattern(img as unknown as HTMLImageElement, "repeat");
    expect(pattern).not.toBeNull();
    ctx.fillStyle = pattern!;
    ctx.fillRect(1, 0, 1, 1);
    expect([...ctx.getImageData(1, 0, 1, 1).data]).toEqual(red);
    await waitForRender();
    expect(sent.filter(isFrame("pixels")).length).toBeGreaterThan(0);
  }
});

test("a slow old image source never replaces the decoded current source", async () => {
  const bitmap = skia().createCanvas(1, 1);
  const source = bitmap.getContext("2d");
  source.fillStyle = "blue";
  source.fillRect(0, 0, 1, 1);
  const old = bitmap.toBuffer("image/png");
  source.fillStyle = "red";
  source.fillRect(0, 0, 1, 1);
  const current = bitmap.toDataURL();
  let reply!: (value: Response) => void;
  let entered!: () => void;
  const request = new Promise<void>((resolve) => { entered = resolve; });
  const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch() {
    entered();
    return new Promise<Response>((resolve) => { reply = resolve; });
  } });
  let image!: HostElement;
  let canvas!: HostElement;
  const { r } = captureRender(h("div", null,
    h("img", { ref: (node) => { if (node) image = node; } }),
    h("canvas", { width: 1, height: 1, ref: (node) => { if (node) canvas = node; } }),
  ));
  try {
    await waitForRender();
    const domImage = image as unknown as HTMLImageElement;
    image.setAttribute("src", new URL(`old-${crypto.randomUUID()}.png`, server.url).href);
    const pending = domImage.decode();
    await request;
    image.setAttribute("src", current);
    await domImage.decode();
    reply(new Response(new Uint8Array(old), { headers: { "Content-Type": "image/png" } }));
    await pending;
    const ctx = context(canvas);
    ctx.drawImage(domImage, 0, 0);
    expect(rgba(ctx)).toEqual(red);
  } finally {
    server.stop(true);
    r.close();
  }
});

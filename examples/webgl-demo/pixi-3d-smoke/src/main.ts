import { Window, withWindow } from "@gpuijs/core/react";
import { Application, Graphics, RendererType } from "pixi.js";
import { CubeGeometry, DirectionalLight, Material3D, Mesh3D, View3D } from "@pixi/3d";

const win = new Window({ width: 650, height: 430, title: "PixiJS 3D on GPUiJS (WebGL2)" });
await withWindow(win, async () => {
  document.body.style.cssText = "padding:20px;background:#f6f8fa;color:#121826";
  const heading = document.createElement("h1");
  heading.textContent = "PixiJS 3D on GPUiJS";
  heading.style.cssText = "font-family:system-ui;font-size:22px;font-weight:bold";
  document.body.appendChild(heading);
  const canvas = document.createElement("canvas");
  canvas.id = "pixi3d";
  canvas.style.cssText = "width:560px;height:320px;display:block";
  document.body.appendChild(canvas);
  const app = new Application();
  const requested = process.env.PIXI_PREFERENCE;
  const preference = requested === "webgpu" ? "webgpu" : requested === "default" ? undefined : "webgl";
  console.error("PROBE before init", { hasWebGPU: Boolean(navigator.gpu), preference: preference ?? "default" });
  await app.init({ canvas, preference, width: 560, height: 320, antialias: true, background: 0x17243a, autoStart: false });
  const view = new View3D({ autoResize: true, environment: { skyColor: 0xc9d6ff, groundColor: 0x3a2f45 } });
  app.stage.addChild(view);
  const cube = new Mesh3D({ geometry: new CubeGeometry(), material: new Material3D({ baseColor: 0xe84b38 }) });
  cube.rotation.y = 0.5;
  cube.rotation.z = 0.18;
  const sun = new DirectionalLight({ intensity: 3 });
  sun.position.set(-3, 5, 2);
  view.root.addChild(cube, sun);
  sun.lookAt(cube.position);
  view.camera.position.set(0, 1.5, 4);
  view.camera.lookAt(cube.position);
  const marker = new Graphics().circle(30, 30, 11).fill(0x2ee693);
  app.stage.addChild(marker);
  app.render();
  if (app.renderer.type !== RendererType.WEBGL) throw new Error("Expected Pixi WebGL renderer on GPUiJS");
  const gl = (app.renderer as unknown as { gl: WebGL2RenderingContext }).gl;
  if (!(gl instanceof WebGL2RenderingContext)) throw new Error("Expected a WebGL2 context");
  const debug = gl.getExtension("WEBGL_debug_renderer_info");
  console.error("PROBE drawn", { webgl: app.renderer.type === RendererType.WEBGL, webglVersion: gl.getParameter(gl.VERSION), driver: gl.getParameter(debug.UNMASKED_RENDERER_WEBGL), stencil: gl.getContextAttributes().stencil, error: gl.getError(), dims: [canvas.width, canvas.height] });
  const [w, h] = [canvas.width, canvas.height];
  const first = new Uint8Array(w * h * 4);
  const second = new Uint8Array(first.length);
  gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, first);
  cube.rotation.y += 0.75;
  app.render();
  gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, second);
  let changed = 0;
  for (let i = 0; i < first.length; i += 4) {
    if (first[i] !== second[i] || first[i + 1] !== second[i + 1] || first[i + 2] !== second[i + 2]) changed++;
  }
  console.error("PROBE rotated", { changed, firstRGB: [...first.subarray(4 * (280 + 160 * w), 4 * (280 + 160 * w) + 3)], error: gl.getError() });
  if (changed < 1000) throw new Error("3D pixels did not update on rotation");
  if (process.env.PIXI_ANIMATE === "1") {
    app.ticker.add((ticker) => { cube.rotation.y += 0.015 * ticker.deltaTime; });
    app.start();
  }
});

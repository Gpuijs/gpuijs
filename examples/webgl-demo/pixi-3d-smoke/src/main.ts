import { rename } from "node:fs/promises";
import { Window, withWindow } from "@gpuijs/core/react";
import { Application, Assets, Graphics, RendererType } from "pixi.js";
import { Model3D, View3D, type Scene3DSource } from "@pixi/3d";
import { AnimationMixer, Color, PerspectiveCamera, Scene, WebGLRenderer } from "three";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { verifyTexture, verifyMotion, readPixels, type Pixels } from "./verify.ts";

const modelURL = "/animated-checker.gltf";
const baseWidth = 260;
const baseHeight = 180;
const nextWidth = 300;
const nextHeight = 212;
const bg = 0x17243a;
const win = new Window({ width: 690, height: 290, title: "GPUiJS 3D compatibility" });

const resultPath = process.env.GPUIJS_3D_REPORT;
await withWindow(win, async () => {
  const result: Record<string, unknown> = {};
  document.body.style.cssText = "padding:16px;background:#f6f8fa;color:#121826;display:flex;gap:16px";
  async function engine(name: string, run: () => Promise<unknown>) {
    try {
      result[name] = await run();
    } catch (error) {
      result[name] = { error: error instanceof Error ? error.stack : String(error) };
    }
  }
  await engine("Three.js", three);
  await engine("PixiJS 3D", pixi);
  const ok = Object.values(result).every((value) => !Object.hasOwn(value as object, "error"));
  const report = { ok, webgpu: Boolean(navigator.gpu), viewport: { scale: devicePixelRatio }, engines: result };
  console.error(JSON.stringify(report, null, 2));
  if (resultPath) {
    const temporary = resultPath + ".tmp";
    // Do not let the runner read a partial report.
    await Bun.write(temporary, JSON.stringify(report, null, 2) + "\n");
    await rename(temporary, resultPath);
  }
});

function target(id: string, label: string) {
  const el = document.createElement("div");
  const title = document.createElement("h2");
  title.textContent = label;
  title.style.cssText = "font: bold 18px system-ui; margin:0 0 8px";
  const canvas = document.createElement("canvas");
  canvas.id = id;
  canvas.style.display = "block";
  el.append(title, canvas);
  document.body.appendChild(el);
  return canvas;
}

function description(gl: WebGL2RenderingContext) {
  if (!(gl instanceof WebGL2RenderingContext)) throw new Error("Expected WebGL2");
  const debug = gl.getExtension("WEBGL_debug_renderer_info");
  return {
    version: gl.getParameter(gl.VERSION),
    driver: debug ? gl.getParameter(debug.UNMASKED_RENDERER_WEBGL) : null,
    attributes: gl.getContextAttributes(),
  };
}

async function three() {
  const canvas = target("three-gltf", "Three.js glTF");
  const renderer = new WebGLRenderer({ canvas, antialias: true });
  const gl = renderer.getContext() as WebGL2RenderingContext;
  const context = description(gl);
  const scene = new Scene();
  scene.background = new Color(bg);
  const camera = new PerspectiveCamera(40, baseWidth / baseHeight, .1, 100);
  camera.position.set(0, 0, 5);
  let loaded = 0;
  const model = await new GLTFLoader().loadAsync(modelURL, (event) => {
    if (!(event instanceof ProgressEvent)) throw new Error("The Three.js loader did not receive a ProgressEvent");
    loaded = event.loaded;
  });
  if (!(loaded > 0)) throw new Error("The Three.js loader did not report real progress");
  scene.add(model.scene);
  if (model.animations[0]?.name !== "Slide") throw new Error("Three.js did not load the authored animation");
  const mixer = new AnimationMixer(model.scene);
  mixer.clipAction(model.animations[0]).play();
  const render = () => {
    renderer.render(scene, camera);
    return readPixels(gl);
  };
  const resize = (w: number, h: number) => {
    renderer.setSize(w, h);
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
  };
  return { ...runFrames(render, (seconds) => mixer.setTime(seconds), resize, context), progressBytes: loaded };
}

async function pixi() {
  const canvas = target("pixi-gltf", "PixiJS 3D glTF");
  const pixi = new Application();
  const requested = process.env.PIXI_PREFERENCE;
  const preference = requested === "webgpu" ? "webgpu" : requested === "default" ? undefined : "webgl";
  await pixi.init({ canvas, preference, width: baseWidth, height: baseHeight, autoDensity: true, antialias: true, background: bg, autoStart: false });
  if (pixi.renderer.type !== RendererType.WEBGL) throw new Error("Expected Pixi's WebGL renderer");
  const gl = (pixi.renderer as unknown as { gl: WebGL2RenderingContext }).gl;
  const context = description(gl);
  const view = new View3D({ autoResize: true });
  view.camera.position.set(0, 0, 5);
  view.camera.lookAt({ x: 0, y: 0, z: 0 });
  pixi.stage.addChild(view);
  const source = await Assets.load<Scene3DSource>(modelURL);
  if (source.textures.length !== 1) throw new Error("PixiJS 3D did not load the fixture texture");
  const model = new Model3D({ source, autoUpdate: false });
  view.root.addChild(model);
  const animation = model.player?.play("Slide");
  if (!animation) throw new Error("PixiJS 3D did not load the authored animation");
  const marker = new Graphics().circle(18, 18, 7).fill(0x2ee693);
  pixi.stage.addChild(marker);
  const render = () => {
    pixi.render();
    return readPixels(gl);
  };
  const resize = (w: number, h: number) => {
    pixi.renderer.resize(w, h);
    canvas.style.width = w + "px";
    canvas.style.height = h + "px";
  };
  return runFrames(render, (seconds) => animation.gotoAndStop(seconds), resize, context);
}

function runFrames(render: () => Pixels, seek: (seconds: number) => unknown, resize: (w: number, h: number) => void, context: ReturnType<typeof description>) {
  resize(baseWidth, baseHeight);
  seek(0);
  const first = render();
  seek(.85);
  const second = render();
  const texture = verifyTexture(first, baseWidth, baseHeight);
  verifyTexture(second, baseWidth, baseHeight);
  const motion = verifyMotion(first, second);
  resize(nextWidth, nextHeight);
  const resized = verifyTexture(render(), nextWidth, nextHeight);
  return { ...context, texture, motion, resized };
}

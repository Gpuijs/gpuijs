// WebGL 1 and 2 for <canvas>, on macOS's OpenGL 4.1 core (Metal underneath) through bun:ffi.
// Each context draws into its own offscreen framebuffer, which stands for WebGL's default one;
// after a task that drew, the renderer reads it back and sends the host its pixels, as a 2D
// canvas's (`sendPixels` in renderer.ts).
// shortcut: a full readback per drawn frame over the pipe; share an IOSurface with the host if big canvases are slow.
import { readFileSync } from "node:fs";
import { skia } from "./media.ts";
import { WEBGL1 } from "./webgl-constants.ts";
import { WebGLRenderingContextBase, type GLCanvas } from "./webgl/context.ts";
import { WebGL2RenderingContext } from "./webgl/webgl2.ts";

export { translateShader } from "./shader.ts";
export type { GLCanvas } from "./webgl/context.ts";
export { WebGL2RenderingContext } from "./webgl/webgl2.ts";
export {
  WebGLActiveInfo,
  WebGLBuffer,
  WebGLFramebuffer,
  WebGLProgram,
  WebGLQuery,
  WebGLRenderbuffer,
  WebGLSampler,
  WebGLShader,
  WebGLShaderPrecisionFormat,
  WebGLSync,
  WebGLTexture,
  WebGLTransformFeedback,
  WebGLUniformLocation,
  WebGLVertexArrayObject,
} from "./webgl/objects.ts";

export class WebGLRenderingContext extends WebGLRenderingContextBase {
  constructor(canvas: GLCanvas, attributes?: WebGLContextAttributes) {
    super(canvas, attributes, 1);
  }
}

export interface WebGLRenderingContext extends Readonly<typeof WEBGL1> {}

Object.assign(WebGLRenderingContext.prototype, WEBGL1);
Object.assign(WebGLRenderingContext, WEBGL1);

/** `canvas.getContext(kind)` for the WebGL kinds; null for others. */
export function createWebGLContext(canvas: GLCanvas, kind: "webgl2", attributes?: WebGLContextAttributes): WebGL2RenderingContext;
export function createWebGLContext(canvas: GLCanvas, kind: "webgl" | "experimental-webgl", attributes?: WebGLContextAttributes): WebGLRenderingContext;
export function createWebGLContext(canvas: GLCanvas, kind: string, attributes?: WebGLContextAttributes): WebGLRenderingContext | WebGL2RenderingContext | null;
export function createWebGLContext(canvas: GLCanvas, kind: string, attributes?: WebGLContextAttributes) {
  if (kind === "webgl2") return new WebGL2RenderingContext(canvas, attributes);
  if (kind === "webgl" || kind === "experimental-webgl") return new WebGLRenderingContext(canvas, attributes);
  return null;
}

/** A file path or its bytes as a Skia image, for texture uploads and `<img>`. */
export function decodeImage(file: string | Buffer) {
  const { Image } = skia();
  const image = new Image();
  image.src = typeof file === "string" ? readFileSync(file) : file;
  return image;
}

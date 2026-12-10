import type { Canvas, Image } from "@napi-rs/canvas";
import { skia } from "../media.ts";
import { GL, RED, GREEN, RG, R8, RG8, HALF_FLOAT_OES, bytes } from "./internals.ts";
import type { TypedArray } from "./internals.ts";

interface PixelData {
  width: number;
  height: number;
  data: ArrayBufferLike | ArrayBufferView;
}

type CanvasSource = { tag: "canvas"; dom: object; pixels(): PixelData | null };
type ImageSource = { tag: "img"; dom: object; decoded(): Image | null };
export type TextureSource = PixelData | CanvasSource | ImageSource | Image | Canvas;
export type TexturePixels = TypedArray | number | null;
export type TextureImage2DArgs =
  | [format: number, type: number, source: TextureSource]
  | [width: number, height: number, border: number, format: number, type: number, pixels: TexturePixels | TextureSource, offset?: number];
export type TextureSubImage2DArgs =
  | [format: number, type: number, source: TextureSource]
  | [width: number, height: number, format: number, type: number, pixels: Exclude<TexturePixels, null> | TextureSource, offset?: number];

// Desktop core GL lacks WebGL1's luminance and alpha textures, and wants float and half-float
// textures sized: an upload's internal format, format and type as core GL takes them, and the
// swizzle that makes a red/green texture read as luminance/alpha.
export function coreFormat(internal: number, format: number, type: number): [number, number, number, number[] | null] {
  if (type === HALF_FLOAT_OES) type = GL.HALF_FLOAT;
  const float = type === GL.FLOAT;
  const half = type === GL.HALF_FLOAT;
  const sized = (bits8: number, bits16: number, bits32: number) => (float ? bits32 : half ? bits16 : bits8);
  switch (internal) {
    case GL.LUMINANCE:
      return [sized(R8, GL.R16F, GL.R32F), RED, type, [RED, RED, RED, GL.ONE]];
    case GL.ALPHA:
      return [sized(R8, GL.R16F, GL.R32F), RED, type, [GL.ZERO, GL.ZERO, GL.ZERO, RED]];
    case GL.LUMINANCE_ALPHA:
      return [sized(RG8, GL.RG16F, GL.RG32F), RG, type, [RED, RED, RED, GREEN]];
    case GL.RGBA:
      return [sized(GL.RGBA8, GL.RGBA16F, GL.RGBA32F), format, type, null];
    case GL.RGB:
      return [sized(GL.RGB8, GL.RGB16F, GL.RGB32F), format, type, null];
    case 0x8c40: // SRGB_EXT
      return [GL.SRGB8, GL.RGB, type, null];
    case 0x8c42: // SRGB_ALPHA_EXT
      return [GL.SRGB8_ALPHA8, GL.RGBA, type, null];
    case GL.DEPTH_COMPONENT:
      return [type === GL.UNSIGNED_SHORT ? GL.DEPTH_COMPONENT16 : GL.DEPTH_COMPONENT24, format, type, null];
    case GL.DEPTH_STENCIL:
      return [GL.DEPTH24_STENCIL8, format, type, null];
  }
  return [internal, format === GL.LUMINANCE ? RED : format, type, null];
}
const CHANNELS: Partial<Record<number, number>> = { [GL.RGBA]: 4, [GL.RGB]: 3, [RED]: 1, [GL.RED]: 1, [RG]: 2, [GL.LUMINANCE]: 1, [GL.ALPHA]: 1, [GL.LUMINANCE_ALPHA]: 2, [GL.RGBA_INTEGER]: 4, [GL.RGB_INTEGER]: 3, [GL.RG_INTEGER]: 2, [GL.RED_INTEGER]: 1, [GL.DEPTH_COMPONENT]: 1, [GL.DEPTH_STENCIL]: 1 };
const TYPE_BYTES: Partial<Record<number, number>> = { [GL.UNSIGNED_BYTE]: 1, [GL.BYTE]: 1, [GL.UNSIGNED_SHORT]: 2, [GL.SHORT]: 2, [GL.HALF_FLOAT]: 2, [HALF_FLOAT_OES]: 2, [GL.UNSIGNED_INT]: 4, [GL.INT]: 4, [GL.FLOAT]: 4 };
// Packed types hold a whole pixel.
const PACKED: Partial<Record<number, number>> = { [GL.UNSIGNED_SHORT_5_6_5]: 2, [GL.UNSIGNED_SHORT_4_4_4_4]: 2, [GL.UNSIGNED_SHORT_5_5_5_1]: 2, [GL.UNSIGNED_INT_24_8]: 4, [GL.UNSIGNED_INT_2_10_10_10_REV]: 4, [GL.UNSIGNED_INT_10F_11F_11F_REV]: 4, [GL.UNSIGNED_INT_5_9_9_9_REV]: 4 };
export const pixelBytes = (format: number, type: number) => PACKED[type] ?? (CHANNELS[format] ?? 4) * (TYPE_BYTES[type] ?? 1);

// Pixels of what `texImage2D` takes besides arrays: ImageData, canvases, <img>/`Image`s, Skia
// images. Straight-alpha RGBA rows, top first.
// shortcut: no <video> frames; read them from the host when a scene textures one.
export function sourcePixels(source: TextureSource) {
  if (source && "data" in source && typeof source.data !== "function" && source.data && source.width != null && !("dom" in source)) {
    return { width: source.width, height: source.height, data: bytes(source.data) };
  }
  if (source && "tag" in source && source.tag === "canvas" && source.dom) {
    const snapshot = source.pixels();
    return snapshot ? { ...snapshot, data: bytes(snapshot.data) } : { width: 0, height: 0, data: new Uint8Array(0) };
  }
  const image = source && "tag" in source && source.tag === "img" && source.dom ? source.decoded() : source;
  if (image && !("width" in image)) throw new TypeError("gpuijs: this texture source has no pixels");
  if (!image?.width) throw new TypeError("gpuijs: this texture source has no pixels (a <video>, or an image still loading)");
  const { createCanvas } = skia();
  const canvas = createCanvas(image.width, image.height);
  const ctx = canvas.getContext("2d");
  ctx.drawImage(image as Image | Canvas, 0, 0);
  return { width: image.width, height: image.height, data: bytes(ctx.getImageData(0, 0, image.width, image.height).data) };
}

// RGBA bytes as `format`/`type` wants them (unsigned bytes, floats or half floats).
export function convertPixels(rgba: Uint8Array, format: number, type: number) {
  const layouts: Partial<Record<number, number[]>> = { [GL.RGBA]: [0, 1, 2, 3], [GL.RGB]: [0, 1, 2], [GL.LUMINANCE]: [0], [RED]: [0], [GL.RED]: [0], [GL.ALPHA]: [3], [GL.LUMINANCE_ALPHA]: [0, 3], [RG]: [0, 1] };
  const channels = layouts[format] ?? [0, 1, 2, 3];
  const n = rgba.length / 4;
  const float = type === GL.FLOAT;
  const half = type === GL.HALF_FLOAT || type === HALF_FLOAT_OES;
  if (channels.length === 4 && !float && !half) return rgba;
  const out = float ? new Float32Array(n * channels.length) : half ? new Uint16Array(n * channels.length) : new Uint8Array(n * channels.length);
  for (let i = 0, o = 0; i < n; i++) {
    for (const c of channels) {
      const v = rgba[i * 4 + c];
      out[o++] = float ? v / 255 : half ? toHalf(v / 255) : v;
    }
  }
  return out;
}

const halfView = new DataView(new ArrayBuffer(4));
function toHalf(v: number) {
  halfView.setFloat32(0, v);
  const x = halfView.getUint32(0);
  const exp = ((x >> 23) & 0xff) - 112;
  if (exp <= 0) return (x >> 16) & 0x8000;
  return ((x >> 16) & 0x8000) | (Math.min(exp, 31) << 10) | ((x >> 13) & 0x3ff);
}

// Rows top to bottom, `rowBytes` apart.
export function flipRows(data: Uint8Array, rowBytes: number, rows: number) {
  const out = new Uint8Array(data.length);
  const per = rowBytes / data.BYTES_PER_ELEMENT;
  for (let y = 0; y < rows; y++) out.set(data.subarray(y * per, (y + 1) * per), (rows - 1 - y) * per);
  return out;
}

export function premultiply(rgba: Uint8Array) {
  const out = new Uint8Array(rgba);
  for (let i = 0; i < out.length; i += 4) {
    const a = out[i + 3] / 255;
    out[i] *= a;
    out[i + 1] *= a;
    out[i + 2] *= a;
  }
  return out;
}

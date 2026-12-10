import { WEBGL1, WEBGL2 } from "../webgl-constants.ts";
import { type Pointer } from "bun:ffi";
import { gl } from "../opengl.ts";

export type Natives = ReturnType<typeof gl>;
export type TypedArray = Exclude<NodeJS.TypedArray, BigInt64Array | BigUint64Array>;

export const GL = { ...WEBGL1, ...WEBGL2 };
// Desktop GL's names for what WebGL doesn't spell (or spells for ES).
export const RED = 0x1903;
export const GREEN = 0x1904;
export const BLUE = 0x1905;
export const NUM_SAMPLE_COUNTS = 0x9380;
export const RG = 0x8227;
export const R8 = 0x8229;
export const RG8 = 0x822b;
export const HALF_FLOAT_OES = 0x8d61;
export const PROGRAM_POINT_SIZE = 0x8642;
export const TEXTURE_CUBE_MAP_SEAMLESS = 0x884f;
export const TEXTURE_SWIZZLE = [0x8e42, 0x8e43, 0x8e44, 0x8e45];
export const UNPACK_FLIP_Y = 0x9240;
export const UNPACK_PREMULTIPLY_ALPHA = 0x9241;
export const UNPACK_COLORSPACE_CONVERSION = 0x9243;
export const BROWSER_DEFAULT = 0x9244;
export const MAX_CLIENT_WAIT_TIMEOUT = 0x9247;
export const UNMASKED_VENDOR = 0x9245;
export const UNMASKED_RENDERER = 0x9246;
export const MAX_ANISOTROPY = 0x84ff;
export const ANY_SAMPLES_PASSED_CONSERVATIVE = 0x8d6a;
export const BACK = 0x0405;
export const INFO_LOG_LENGTH = 0x8b84;

export const one = new Int32Array(1);
export const genOne = (fn: Natives["glGenBuffers"]) => (fn(1, one), one[0]);
export const deleteOne = (fn: Natives["glDeleteBuffers"], id: number) => fn(1, new Uint32Array([id]));
export const getInt = <Args extends number[]>(fn: (...args: [...Args, Int32Array]) => void, ...args: Args) => (fn(...args, one), one[0]);
export const cstr = (s: string) => Buffer.from(`${s}\0`);
export const bytes = (v: ArrayBufferLike | ArrayBufferView | null) => (ArrayBuffer.isView(v) ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : (v == null ? new Uint8Array(0) : new Uint8Array(v)));
// OpenGL uses pointer arguments as byte offsets while a buffer is bound.
export function bufferPointer(value: number | NodeJS.TypedArray | null): Pointer | NodeJS.TypedArray | null {
  return typeof value === "number" ? value as Pointer : value;
}

export function isTypedArray(value: unknown): value is NodeJS.TypedArray {
  return ArrayBuffer.isView(value) && !(value instanceof DataView);
}

// A WebGL2 `srcOffset`/`length` pair over a typed array, in elements.
export const slice = <T extends NodeJS.TypedArray>(v: T, offset = 0, length = 0) => (offset || length ? v.subarray(offset, length ? offset + length : undefined) as T : v);

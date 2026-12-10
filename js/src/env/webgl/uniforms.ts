import { gl } from "../opengl.ts";
import { GL } from "./internals.ts";
import { WebGLUniformLocation } from "./objects.ts";
import type { WebGLRenderingContextBase } from "./context.ts";

export type UniformValues = ArrayLike<number>;
export type UniformArray = Float32ArrayConstructor | Int32ArrayConstructor | Uint32ArrayConstructor;

// [components, kind] per uniform type: f float, i int, u uint, b bool.
export const UNIFORM_SHAPES: Partial<Record<number, [number, "f" | "i" | "u" | "b"]>> = {
  [GL.FLOAT]: [1, "f"], [GL.FLOAT_VEC2]: [2, "f"], [GL.FLOAT_VEC3]: [3, "f"], [GL.FLOAT_VEC4]: [4, "f"],
  [GL.FLOAT_MAT2]: [4, "f"], [GL.FLOAT_MAT3]: [9, "f"], [GL.FLOAT_MAT4]: [16, "f"],
  [0x8b65]: [6, "f"], [0x8b66]: [8, "f"], [0x8b67]: [6, "f"], [0x8b68]: [12, "f"], [0x8b69]: [8, "f"], [0x8b6a]: [12, "f"],
  [GL.INT]: [1, "i"], [GL.INT_VEC2]: [2, "i"], [GL.INT_VEC3]: [3, "i"], [GL.INT_VEC4]: [4, "i"],
  [GL.UNSIGNED_INT]: [1, "u"], [GL.UNSIGNED_INT_VEC2]: [2, "u"], [GL.UNSIGNED_INT_VEC3]: [3, "u"], [GL.UNSIGNED_INT_VEC4]: [4, "u"],
  [GL.BOOL]: [1, "b"], [GL.BOOL_VEC2]: [2, "b"], [GL.BOOL_VEC3]: [3, "b"], [GL.BOOL_VEC4]: [4, "b"],
};

export type Prototype = Record<string, unknown>;

export const COMPONENT_COUNTS = [1, 2, 3, 4] as const;
type ComponentCount = (typeof COMPONENT_COUNTS)[number];
type UniformKind = "f" | "i" | "ui";
type UniformInput<Count extends ComponentCount> = {
  1: [number]; 2: [number, number]; 3: [number, number, number]; 4: [number, number, number, number];
}[Count];
export type ScalarUniforms<Kind extends UniformKind> = {
  [Count in ComponentCount as `uniform${Count}${Kind}`]: (location: WebGLUniformLocation | null, ...values: UniformInput<Count>) => void;
};
type VectorUniform = (location: WebGLUniformLocation | null, data: UniformValues, offset?: number, length?: number) => void;
export type VectorUniforms<Kind extends UniformKind> = {
  [Name in `uniform${ComponentCount}${Kind}v`]: VectorUniform;
};

export function installUniforms(prototype: Prototype, suffix: UniformKind, Type: UniformArray) {
  for (const n of COMPONENT_COUNTS) {
    const symbol = `glUniform${n}${suffix}` as const;
    prototype[`uniform${n}${suffix}`] = function (this: WebGLRenderingContextBase, location: WebGLUniformLocation | null, ...values: number[]) {
      this._uniform(gl()[symbol] as (id: number, ...values: number[]) => void, location, ...values);
    };
    prototype[`uniform${n}${suffix}v`] = function (this: WebGLRenderingContextBase, location: WebGLUniformLocation | null, data: UniformValues, srcOffset?: number, length?: number) {
      this._uniformv(gl()[`${symbol}v`], Type, n, location, data, srcOffset, length);
    };
  }
}

export const MATRIX_SHAPES = [["2", 4], ["3", 9], ["4", 16], ["2x3", 6], ["2x4", 8], ["3x2", 6], ["3x4", 12], ["4x2", 8], ["4x3", 12]] as const;
type MatrixShape = (typeof MATRIX_SHAPES)[number][0];
export type MatrixUniforms = {
  [Name in `uniformMatrix${MatrixShape}fv`]: (location: WebGLUniformLocation | null, transpose: boolean, data: UniformValues, offset?: number, length?: number) => void;
};
export type VectorAttributes = {
  [Name in `vertexAttrib${ComponentCount}fv`]: (index: number, values: UniformValues) => void;
};

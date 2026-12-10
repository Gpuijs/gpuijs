import { ptr } from "bun:ffi";
import { gl, use } from "../opengl.ts";
import { WEBGL1, WEBGL2 } from "../webgl-constants.ts";
import { GL, NUM_SAMPLE_COUNTS, MAX_ANISOTROPY, ANY_SAMPLES_PASSED_CONSERVATIVE, BACK, genOne, deleteOne, getInt, cstr, bytes, bufferPointer, slice, one } from "./internals.ts";
import type { Natives, TypedArray } from "./internals.ts";
import { WebGLBuffer, WebGLProgram, WebGLQuery, WebGLSampler, WebGLSync, WebGLTexture, WebGLTransformFeedback, WebGLVertexArrayObject } from "./objects.ts";
import { coreFormat } from "./pixels.ts";
import type { TexturePixels } from "./pixels.ts";
import { installUniforms } from "./uniforms.ts";
import type { Prototype, ScalarUniforms, VectorUniforms } from "./uniforms.ts";
import { WebGLRenderingContextBase, GLCanvas } from "./context.ts";

export class WebGL2RenderingContext extends WebGLRenderingContextBase {
  constructor(canvas: GLCanvas, attributes?: WebGLContextAttributes) {
    super(canvas, attributes, 2);
  }
  createVertexArray() {
    return this._createVertexArray();
  }
  deleteVertexArray(v: WebGLVertexArrayObject | null) {
    this._deleteVertexArray(v);
  }
  isVertexArray(v: WebGLVertexArrayObject | null) {
    return this._isVertexArray(v);
  }
  bindVertexArray(v: WebGLVertexArrayObject | null) {
    this._bindVertexArray(v);
  }
  drawArraysInstanced(...a: Parameters<WebGLRenderingContextBase["_drawArraysInstanced"]>) {
    this._drawArraysInstanced(...a);
  }
  drawElementsInstanced(...a: Parameters<WebGLRenderingContextBase["_drawElementsInstanced"]>) {
    this._drawElementsInstanced(...a);
  }
  drawRangeElements(mode: number, start: number, end: number, count: number, type: number, offset: number) {
    use(this);
    gl().glDrawRangeElements(mode, start, end, count, type, bufferPointer(offset));
    this._drew();
  }
  drawBuffers(buffers: ArrayLike<number>) {
    this._drawBuffers(buffers);
  }
  vertexAttribDivisor(index: number, divisor: number) {
    use(this);
    gl().glVertexAttribDivisor(index, divisor);
  }
  vertexAttribIPointer(index: number, size: number, type: number, stride: number, offset: number) {
    use(this);
    gl().glVertexAttribIPointer(index, size, type, stride, bufferPointer(offset));
  }
  vertexAttribI4i(index: number, x: number, y: number, z: number, w: number) {
    use(this);
    gl().glVertexAttribI4i(index, x, y, z, w);
  }
  vertexAttribI4ui(index: number, x: number, y: number, z: number, w: number) {
    use(this);
    gl().glVertexAttribI4ui(index, x, y, z, w);
  }
  vertexAttribI4iv(index: number, v: ArrayLike<number>) {
    use(this);
    gl().glVertexAttribI4iv(index, Int32Array.from(v));
  }
  vertexAttribI4uiv(index: number, v: ArrayLike<number>) {
    use(this);
    gl().glVertexAttribI4uiv(index, Uint32Array.from(v));
  }
  readBuffer(src: number) {
    use(this);
    gl().glReadBuffer(src === BACK ? GL.COLOR_ATTACHMENT0 : src);
  }
  blitFramebuffer(...a: Parameters<Natives["glBlitFramebuffer"]>) {
    use(this);
    gl().glBlitFramebuffer(...a);
    this._drew();
  }
  renderbufferStorageMultisample(target: number, samples: number, internalformat: number, width: number, height: number) {
    use(this);
    gl().glRenderbufferStorageMultisample(target, samples, internalformat, width, height);
  }
  framebufferTextureLayer(target: number, attachment: number, texture: WebGLTexture | null, level: number, layer: number) {
    use(this);
    gl().glFramebufferTextureLayer(target, attachment, texture?._id ?? 0, level, layer);
  }
  // Not in GL 4.1; it's only a hint.
  invalidateFramebuffer() {}
  invalidateSubFramebuffer() {}
  getInternalformatParameter(target: number, internalformat: number, pname: number) {
    use(this);
    const count = getInt(gl().glGetInternalformativ, target, internalformat, NUM_SAMPLE_COUNTS, 1);
    const samples = new Int32Array(count);
    if (count) gl().glGetInternalformativ(target, internalformat, pname, count, samples);
    return samples;
  }
  clearBufferfv(buffer: number, drawbuffer: number, values: ArrayLike<number>, srcOffset = 0) {
    use(this);
    gl().glClearBufferfv(buffer, drawbuffer, slice(values instanceof Float32Array ? values : Float32Array.from(values), srcOffset));
    this._drew();
  }
  clearBufferiv(buffer: number, drawbuffer: number, values: ArrayLike<number>, srcOffset = 0) {
    use(this);
    gl().glClearBufferiv(buffer, drawbuffer, slice(values instanceof Int32Array ? values : Int32Array.from(values), srcOffset));
    this._drew();
  }
  clearBufferuiv(buffer: number, drawbuffer: number, values: ArrayLike<number>, srcOffset = 0) {
    use(this);
    gl().glClearBufferuiv(buffer, drawbuffer, slice(values instanceof Uint32Array ? values : Uint32Array.from(values), srcOffset));
    this._drew();
  }
  clearBufferfi(buffer: number, drawbuffer: number, depth: number, stencil: number) {
    use(this);
    gl().glClearBufferfi(buffer, drawbuffer, depth, stencil);
    this._drew();
  }
  bindBufferBase(target: number, index: number, buffer: WebGLBuffer | null) {
    use(this);
    gl().glBindBufferBase(target, index, buffer?._id ?? 0);
  }
  bindBufferRange(target: number, index: number, buffer: WebGLBuffer | null, offset: number, size: number) {
    use(this);
    gl().glBindBufferRange(target, index, buffer?._id ?? 0, offset, size);
  }
  copyBufferSubData(readTarget: number, writeTarget: number, readOffset: number, writeOffset: number, size: number) {
    use(this);
    gl().glCopyBufferSubData(readTarget, writeTarget, readOffset, writeOffset, size);
  }
  getBufferSubData(target: number, srcByteOffset: number, dst: TypedArray, dstOffset = 0, length = 0) {
    use(this);
    const b = bytes(slice(dst, dstOffset, length));
    gl().glGetBufferSubData(target, srcByteOffset, b.byteLength, b);
  }
  getIndexedParameter(target: number, index: number) {
    use(this);
    const v = getInt(gl().glGetIntegeri_v, target, index);
    return target === GL.TRANSFORM_FEEDBACK_BUFFER_BINDING || target === GL.UNIFORM_BUFFER_BINDING ? this._wrap(WebGLBuffer, v) : v;
  }
  texStorage2D(target: number, levels: number, internalformat: number, width: number, height: number) {
    use(this);
    gl().glTexStorage2D(target, levels, internalformat, width, height);
  }
  texStorage3D(target: number, levels: number, internalformat: number, width: number, height: number, depth: number) {
    use(this);
    gl().glTexStorage3D(target, levels, internalformat, width, height, depth);
  }
  texImage3D(target: number, level: number, internalformat: number, width: number, height: number, depth: number, border: number, format: number, type: number, pixels: TexturePixels, srcOffset = 0) {
    use(this);
    const [ifmt, fmt, ty, swizzle] = coreFormat(internalformat, format, type);
    if (pixels != null && typeof pixels === "object" && !ArrayBuffer.isView(pixels)) throw new TypeError("gpuijs: texImage3D takes arrays or a pixel unpack buffer offset, not image sources");
    const data = typeof pixels === "number" ? pixels : this._unpackArray(pixels && slice(pixels, srcOffset), width, height, format, type, depth);
    gl().glTexImage3D(target, level, ifmt, width, height, depth, border, fmt, ty, bufferPointer(data ?? null));
    if (level === 0) this._swizzle(target, swizzle);
  }
  texSubImage3D(target: number, level: number, x: number, y: number, z: number, width: number, height: number, depth: number, format: number, type: number, pixels: Exclude<TexturePixels, null>, srcOffset = 0) {
    use(this);
    const [, fmt, ty] = coreFormat(format, format, type);
    if (pixels != null && typeof pixels === "object" && !ArrayBuffer.isView(pixels)) throw new TypeError("gpuijs: texSubImage3D takes arrays or a pixel unpack buffer offset, not image sources");
    const data = typeof pixels === "number" ? pixels : this._unpackArray(slice(pixels, srcOffset), width, height, format, type, depth);
    gl().glTexSubImage3D(target, level, x, y, z, width, height, depth, fmt, ty, bufferPointer(data));
  }
  copyTexSubImage3D(...a: Parameters<Natives["glCopyTexSubImage3D"]>) {
    use(this);
    gl().glCopyTexSubImage3D(...a);
  }
  compressedTexImage3D(target: number, level: number, internalformat: number, width: number, height: number, depth: number, border: number, data: number | TypedArray, srcOffset = 0, length = 0) {
    use(this);
    if (typeof data === "number") return void gl().glCompressedTexImage3D(target, level, internalformat, width, height, depth, border, data, bufferPointer(srcOffset));
    const b = bytes(slice(data, srcOffset, length));
    gl().glCompressedTexImage3D(target, level, internalformat, width, height, depth, border, b.byteLength, b);
  }
  compressedTexSubImage3D(target: number, level: number, x: number, y: number, z: number, width: number, height: number, depth: number, format: number, data: number | TypedArray, srcOffset = 0, length = 0) {
    use(this);
    if (typeof data === "number") return void gl().glCompressedTexSubImage3D(target, level, x, y, z, width, height, depth, format, data, bufferPointer(srcOffset));
    const b = bytes(slice(data, srcOffset, length));
    gl().glCompressedTexSubImage3D(target, level, x, y, z, width, height, depth, format, b.byteLength, b);
  }
  getFragDataLocation(program: WebGLProgram, name: string) {
    use(this);
    return gl().glGetFragDataLocation(program._id, cstr(name));
  }
  // Uniform blocks
  getUniformBlockIndex(program: WebGLProgram, name: string) {
    use(this);
    return gl().glGetUniformBlockIndex(program._id, cstr(name));
  }
  uniformBlockBinding(program: WebGLProgram, index: number, binding: number) {
    use(this);
    gl().glUniformBlockBinding(program._id, index, binding);
  }
  getActiveUniformBlockName(program: WebGLProgram, index: number) {
    use(this);
    const name = new Uint8Array(512);
    gl().glGetActiveUniformBlockName(program._id, index, 512, one, name);
    return Buffer.from(name.subarray(0, one[0])).toString();
  }
  getActiveUniformBlockParameter(program: WebGLProgram, index: number, pname: number) {
    use(this);
    const g = gl();
    if (pname === GL.UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES) {
      const n = getInt(g.glGetActiveUniformBlockiv, program._id, index, GL.UNIFORM_BLOCK_ACTIVE_UNIFORMS);
      const out = new Uint32Array(n);
      if (n) g.glGetActiveUniformBlockiv(program._id, index, pname, out);
      return out;
    }
    const v = getInt(g.glGetActiveUniformBlockiv, program._id, index, pname);
    return pname === GL.UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER || pname === GL.UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER ? Boolean(v) : v;
  }
  getUniformIndices(program: WebGLProgram, names: readonly string[]) {
    use(this);
    const strings = names.map(cstr);
    const out = new Uint32Array(names.length);
    gl().glGetUniformIndices(program._id, names.length, new BigUint64Array(strings.map((s) => BigInt(ptr(s)))), out);
    return [...out];
  }
  getActiveUniforms(program: WebGLProgram, indices: ArrayLike<number>, pname: number) {
    use(this);
    const out = new Int32Array(indices.length);
    gl().glGetActiveUniformsiv(program._id, indices.length, Uint32Array.from(indices), pname, out);
    return pname === GL.UNIFORM_IS_ROW_MAJOR ? [...out].map(Boolean) : [...out];
  }
  // Queries
  createQuery() {
    return this._create(WebGLQuery, () => genOne(gl().glGenQueries));
  }
  deleteQuery(o: WebGLQuery | null) {
    this._delete(o, (id) => deleteOne(gl().glDeleteQueries, id));
  }
  isQuery(o: WebGLQuery | null) {
    return this._is(o, WebGLQuery, gl().glIsQuery);
  }
  // Core GL 4.1 has no conservative occlusion query; the exact one answers the same question.
  beginQuery(target: number, query: WebGLQuery) {
    use(this);
    gl().glBeginQuery(target === ANY_SAMPLES_PASSED_CONSERVATIVE ? GL.ANY_SAMPLES_PASSED : target, query._id);
  }
  endQuery(target: number) {
    use(this);
    gl().glEndQuery(target === ANY_SAMPLES_PASSED_CONSERVATIVE ? GL.ANY_SAMPLES_PASSED : target);
  }
  getQuery(target: number, pname: number) {
    use(this);
    return this._wrap(WebGLQuery, getInt(gl().glGetQueryiv, target === ANY_SAMPLES_PASSED_CONSERVATIVE ? GL.ANY_SAMPLES_PASSED : target, pname));
  }
  getQueryParameter(query: WebGLQuery, pname: number) {
    use(this);
    const v = new Uint32Array(1);
    gl().glGetQueryObjectuiv(query._id, pname, v);
    return pname === GL.QUERY_RESULT_AVAILABLE ? Boolean(v[0]) : v[0];
  }
  // Samplers
  createSampler() {
    return this._create(WebGLSampler, () => genOne(gl().glGenSamplers));
  }
  deleteSampler(o: WebGLSampler | null) {
    this._delete(o, (id) => deleteOne(gl().glDeleteSamplers, id));
  }
  isSampler(o: WebGLSampler | null) {
    return this._is(o, WebGLSampler, gl().glIsSampler);
  }
  bindSampler(unit: number, sampler: WebGLSampler | null) {
    use(this);
    gl().glBindSampler(unit, sampler?._id ?? 0);
  }
  samplerParameteri(sampler: WebGLSampler, pname: number, param: number) {
    use(this);
    gl().glSamplerParameteri(sampler._id, pname, param);
  }
  samplerParameterf(sampler: WebGLSampler, pname: number, param: number) {
    use(this);
    gl().glSamplerParameterf(sampler._id, pname, param);
  }
  getSamplerParameter(sampler: WebGLSampler, pname: number) {
    use(this);
    if (pname === GL.TEXTURE_MIN_LOD || pname === GL.TEXTURE_MAX_LOD || pname === MAX_ANISOTROPY) {
      const v = new Float32Array(1);
      gl().glGetSamplerParameterfv(sampler._id, pname, v);
      return v[0];
    }
    return getInt(gl().glGetSamplerParameteriv, sampler._id, pname);
  }
  // Sync objects
  fenceSync(condition: number, flags: number) {
    use(this);
    const sync = new WebGLSync(this, gl().glFenceSync(condition, flags));
    return sync._id ? sync : null;
  }
  clientWaitSync(sync: WebGLSync, flags: number, timeout: number) {
    use(this);
    return gl().glClientWaitSync(sync._id, flags, BigInt(Math.max(0, timeout)));
  }
  waitSync(sync: WebGLSync, flags: number) {
    use(this);
    gl().glWaitSync(sync._id, flags, 0xffffffffffffffffn);
  }
  deleteSync(sync: WebGLSync | null) {
    if (!sync || sync._deleted) return;
    use(this);
    sync._deleted = true;
    gl().glDeleteSync(sync._id);
  }
  isSync(sync: unknown) {
    if (!(sync instanceof WebGLSync) || sync._deleted) return false;
    use(this);
    return Boolean(gl().glIsSync(sync._id));
  }
  getSyncParameter(sync: WebGLSync, pname: number) {
    use(this);
    gl().glGetSynciv(sync._id, pname, 1, null, one);
    return one[0];
  }
  // Transform feedback
  createTransformFeedback() {
    return this._create(WebGLTransformFeedback, () => genOne(gl().glGenTransformFeedbacks));
  }
  deleteTransformFeedback(o: WebGLTransformFeedback | null) {
    this._delete(o, (id) => deleteOne(gl().glDeleteTransformFeedbacks, id));
  }
  isTransformFeedback(o: WebGLTransformFeedback | null) {
    return this._is(o, WebGLTransformFeedback, gl().glIsTransformFeedback);
  }
  bindTransformFeedback(target: number, tf: WebGLTransformFeedback | null) {
    use(this);
    gl().glBindTransformFeedback(target, tf?._id ?? 0);
  }
  beginTransformFeedback(mode: number) {
    use(this);
    gl().glBeginTransformFeedback(mode);
  }
  endTransformFeedback() {
    use(this);
    gl().glEndTransformFeedback();
  }
  pauseTransformFeedback() {
    use(this);
    gl().glPauseTransformFeedback();
  }
  resumeTransformFeedback() {
    use(this);
    gl().glResumeTransformFeedback();
  }
  transformFeedbackVaryings(program: WebGLProgram, varyings: readonly string[], mode: number) {
    use(this);
    const strings = varyings.map(cstr);
    gl().glTransformFeedbackVaryings(program._id, varyings.length, new BigUint64Array(strings.map((s) => BigInt(ptr(s)))), mode);
  }
  getTransformFeedbackVarying(program: WebGLProgram, index: number) {
    return this._active((id, i, n, len, size, type, name) => gl().glGetTransformFeedbackVarying(id, i, n, len, size, type, name), program, index);
  }
}
installUniforms(WebGL2RenderingContext.prototype as unknown as Prototype, "ui", Uint32Array);

export interface WebGL2RenderingContext extends Readonly<typeof WEBGL1>, Readonly<typeof WEBGL2>, ScalarUniforms<"ui">, VectorUniforms<"ui"> {}

Object.assign(WebGL2RenderingContext.prototype, WEBGL1, WEBGL2);
Object.assign(WebGL2RenderingContext, WEBGL1, WEBGL2);

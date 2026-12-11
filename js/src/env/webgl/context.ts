import { CString, ptr, type Pointer } from "bun:ffi";
import { translateShader } from "../shader.ts";
import { createContext, gl, use } from "../opengl.ts";
import type { NativeContext } from "../opengl/platform.ts";
import { EXTENSIONS } from "../webgl-constants.ts";
import { GL, RED, GREEN, BLUE, RG, PROGRAM_POINT_SIZE, TEXTURE_CUBE_MAP_SEAMLESS, TEXTURE_SWIZZLE, UNPACK_FLIP_Y, UNPACK_PREMULTIPLY_ALPHA, UNPACK_COLORSPACE_CONVERSION, BROWSER_DEFAULT, MAX_CLIENT_WAIT_TIMEOUT, UNMASKED_VENDOR, UNMASKED_RENDERER, MAX_ANISOTROPY, BACK, INFO_LOG_LENGTH, genOne, deleteOne, getInt, cstr, bytes, bufferPointer, isTypedArray, slice, one } from "./internals.ts";
import type { Natives, TypedArray } from "./internals.ts";
import { WebGLObject, WebGLBuffer, WebGLFramebuffer, WebGLProgram, WebGLRenderbuffer, WebGLSampler, WebGLShader, WebGLTexture, WebGLTransformFeedback, WebGLVertexArrayObject, WebGLUniformLocation, WebGLActiveInfo, WebGLShaderPrecisionFormat } from "./objects.ts";
import { pixelBytes, coreFormat, sourcePixels, convertPixels, flipRows, premultiply } from "./pixels.ts";
import type { TextureSource, TextureImage2DArgs, TextureSubImage2DArgs } from "./pixels.ts";
import { UNIFORM_SHAPES, installUniforms, COMPONENT_COUNTS, MATRIX_SHAPES } from "./uniforms.ts";
import type { UniformValues, UniformArray, Prototype, ScalarUniforms, VectorUniforms, MatrixUniforms, VectorAttributes } from "./uniforms.ts";

type NativeArray = (first: number, count: number, output: NodeJS.TypedArray) => void;
type Version = 1 | 2;

export interface GLCanvas {
  width: number;
  height: number;
  dom: { paint(canvas: GLCanvas): void };
}

interface VertexArrayExtension {
  VERTEX_ARRAY_BINDING_OES: number;
  createVertexArrayOES(): WebGLVertexArrayObject | null;
  deleteVertexArrayOES(vao: WebGLVertexArrayObject | null): void;
  isVertexArrayOES(vao: WebGLVertexArrayObject | null): boolean;
  bindVertexArrayOES(vao: WebGLVertexArrayObject | null): void;
}

// What `getParameter` answers with an object for: its binding's GL query and wrapper class.
type ResourceClass<T extends WebGLObject = WebGLObject> = new (context: WebGLRenderingContextBase, id: number) => T;

const BINDINGS: Partial<Record<number, ResourceClass>> = {
  [GL.ARRAY_BUFFER_BINDING]: WebGLBuffer,
  [GL.ELEMENT_ARRAY_BUFFER_BINDING]: WebGLBuffer,
  [GL.COPY_READ_BUFFER_BINDING]: WebGLBuffer,
  [GL.COPY_WRITE_BUFFER_BINDING]: WebGLBuffer,
  [GL.PIXEL_PACK_BUFFER_BINDING]: WebGLBuffer,
  [GL.PIXEL_UNPACK_BUFFER_BINDING]: WebGLBuffer,
  [GL.TRANSFORM_FEEDBACK_BUFFER_BINDING]: WebGLBuffer,
  [GL.UNIFORM_BUFFER_BINDING]: WebGLBuffer,
  [GL.CURRENT_PROGRAM]: WebGLProgram,
  [GL.TEXTURE_BINDING_2D]: WebGLTexture,
  [GL.TEXTURE_BINDING_CUBE_MAP]: WebGLTexture,
  [GL.TEXTURE_BINDING_3D]: WebGLTexture,
  [GL.TEXTURE_BINDING_2D_ARRAY]: WebGLTexture,
  [GL.FRAMEBUFFER_BINDING]: WebGLFramebuffer,
  [GL.READ_FRAMEBUFFER_BINDING]: WebGLFramebuffer,
  [GL.RENDERBUFFER_BINDING]: WebGLRenderbuffer,
  [GL.VERTEX_ARRAY_BINDING]: WebGLVertexArrayObject,
  [GL.TRANSFORM_FEEDBACK_BINDING]: WebGLTransformFeedback,
  [GL.SAMPLER_BINDING]: WebGLSampler,
};
const BOOLEANS = new Set<number>([GL.BLEND, GL.CULL_FACE, GL.DEPTH_TEST, GL.DEPTH_WRITEMASK, GL.DITHER, GL.POLYGON_OFFSET_FILL, GL.SAMPLE_ALPHA_TO_COVERAGE, GL.SAMPLE_COVERAGE, GL.SAMPLE_COVERAGE_INVERT, GL.SCISSOR_TEST, GL.STENCIL_TEST, GL.RASTERIZER_DISCARD, GL.TRANSFORM_FEEDBACK_ACTIVE, GL.TRANSFORM_FEEDBACK_PAUSED]);
const FLOATS = new Set<number>([GL.LINE_WIDTH, GL.DEPTH_CLEAR_VALUE, GL.POLYGON_OFFSET_FACTOR, GL.POLYGON_OFFSET_UNITS, GL.SAMPLE_COVERAGE_VALUE, GL.MAX_TEXTURE_LOD_BIAS, MAX_ANISOTROPY]);
const INT64S = new Set<number>([GL.MAX_SERVER_WAIT_TIMEOUT, GL.MAX_UNIFORM_BLOCK_SIZE, GL.MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS, GL.MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS]);
// pname -> [array type, length]
const VECTORS: Partial<Record<number, [Int32ArrayConstructor | Float32ArrayConstructor, number]>> = {
  [GL.VIEWPORT]: [Int32Array, 4],
  [GL.SCISSOR_BOX]: [Int32Array, 4],
  [GL.MAX_VIEWPORT_DIMS]: [Int32Array, 2],
  [GL.COLOR_CLEAR_VALUE]: [Float32Array, 4],
  [GL.BLEND_COLOR]: [Float32Array, 4],
  [GL.DEPTH_RANGE]: [Float32Array, 2],
  [GL.ALIASED_LINE_WIDTH_RANGE]: [Float32Array, 2],
};
const PROGRAM_BOOLEANS = new Set<number>([GL.DELETE_STATUS, GL.LINK_STATUS, GL.VALIDATE_STATUS]);
const SHADER_BOOLEANS = new Set<number>([GL.DELETE_STATUS, GL.COMPILE_STATUS]);

export class WebGLRenderingContextBase {
  declare readonly canvas: GLCanvas;
  declare readonly _version: Version;
  declare readonly _native: NativeContext;
  declare readonly _attrs: Required<Omit<WebGLContextAttributes, "xrCompatible">> & Pick<WebGLContextAttributes, "xrCompatible">;
  declare readonly _unpack: { flipY: boolean; premultiply: boolean; colorspace: number | boolean };
  declare readonly _objects: Map<string, Map<number, WebGLObject>>;
  declare readonly _extensions: Map<string, object>;
  declare readonly _vao: number;
  declare readonly _fbo: number;
  declare readonly _color: number;
  declare readonly _depth: number;
  declare readonly _samples: number;
  declare readonly _resolveFbo: number | undefined;
  declare readonly _resolveColor: number | undefined;
  declare _size: [number, number];
  declare _defaultBound?: boolean;

  constructor(canvas: GLCanvas, attributes: WebGLContextAttributes = {}, version: Version) {
    this.canvas = canvas;
    this._version = version;
    this._attrs = { alpha: true, depth: true, stencil: false, antialias: true, premultipliedAlpha: true, preserveDrawingBuffer: false, powerPreference: "default", failIfMajorPerformanceCaveat: false, desynchronized: false, ...attributes };
    this._native = createContext(this);
    this._unpack = { flipY: false, premultiply: false, colorspace: BROWSER_DEFAULT };
    // GL name -> wrapper, per class, for getParameter's object answers.
    this._objects = new Map();
    this._extensions = new Map();
    use(this);
    const g = gl();
    // WebGL's vertex array 0: core GL has none to draw with.
    this._vao = genOne(g.glGenVertexArrays);
    g.glBindVertexArray(this._vao);
    // WebGL sizes points from the shader and samples cube maps seamlessly.
    g.glEnable(PROGRAM_POINT_SIZE);
    g.glEnable(TEXTURE_CUBE_MAP_SEAMLESS);
    this._fbo = genOne(g.glGenFramebuffers);
    this._color = genOne(g.glGenRenderbuffers);
    this._depth = genOne(g.glGenRenderbuffers);
    this._samples = this._attrs.antialias ? 4 : 0;
    // Multisampled drawing resolves into this for reading.
    if (this._samples) {
      this._resolveFbo = genOne(g.glGenFramebuffers);
      this._resolveColor = genOne(g.glGenRenderbuffers);
    }
    this._resizeDrawingBuffer();
    g.glBindFramebuffer(GL.FRAMEBUFFER, this._fbo);
    g.glViewport(0, 0, this.drawingBufferWidth, this.drawingBufferHeight);
    g.glScissor(0, 0, this.drawingBufferWidth, this.drawingBufferHeight);
  }

  get drawingBufferWidth() {
    return Math.max(1, this.canvas.width);
  }
  get drawingBufferHeight() {
    return Math.max(1, this.canvas.height);
  }
  get drawingBufferColorSpace() {
    return "srgb";
  }

  /** Resizes or resets the default drawing buffer without disturbing user GL bindings. */
  _resizeDrawingBuffer(reset = false) {
    use(this);
    const g = gl();
    const [w, h] = [this.drawingBufferWidth, this.drawingBufferHeight];
    const resized = this._size?.[0] !== w || this._size?.[1] !== h;
    if (!reset && !resized) return;
    this._size = [w, h];
    const draw = getInt(g.glGetIntegerv, GL.DRAW_FRAMEBUFFER_BINDING);
    if (resized) {
      const rb = getInt(g.glGetIntegerv, GL.RENDERBUFFER_BINDING);
      const storage = (id: number, format: number, samples: number) => {
        g.glBindRenderbuffer(GL.RENDERBUFFER, id);
        samples ? g.glRenderbufferStorageMultisample(GL.RENDERBUFFER, samples, format, w, h) : g.glRenderbufferStorage(GL.RENDERBUFFER, format, w, h);
      };
      // Without alpha, an RGB buffer reads back opaque.
      const color = this._attrs.alpha ? GL.RGBA8 : GL.RGB8;
      storage(this._color, color, this._samples);
      g.glBindFramebuffer(GL.DRAW_FRAMEBUFFER, this._fbo);
      g.glFramebufferRenderbuffer(GL.DRAW_FRAMEBUFFER, GL.COLOR_ATTACHMENT0, GL.RENDERBUFFER, this._color);
      if (this._attrs.depth || this._attrs.stencil) {
        storage(this._depth, GL.DEPTH24_STENCIL8, this._samples);
        g.glFramebufferRenderbuffer(GL.DRAW_FRAMEBUFFER, GL.DEPTH_STENCIL_ATTACHMENT, GL.RENDERBUFFER, this._depth);
      }
      if (this._samples) {
        storage(this._resolveColor!, color, 0);
        g.glBindFramebuffer(GL.DRAW_FRAMEBUFFER, this._resolveFbo!);
        g.glFramebufferRenderbuffer(GL.DRAW_FRAMEBUFFER, GL.COLOR_ATTACHMENT0, GL.RENDERBUFFER, this._resolveColor!);
      }
      g.glBindRenderbuffer(GL.RENDERBUFFER, rb);
    }
    g.glBindFramebuffer(GL.DRAW_FRAMEBUFFER, this._fbo);
    this._clearDrawingBuffer();
    g.glBindFramebuffer(GL.DRAW_FRAMEBUFFER, draw || this._fbo);
  }

  /** Clear even when drawing to BACK is disabled or limited by scissor/write masks. */
  _clearDrawingBuffer() {
    const g = gl();
    const colors = new Uint8Array(4);
    const writeDepth = new Uint8Array(1);
    g.glGetBooleanv(GL.COLOR_WRITEMASK, colors);
    g.glGetBooleanv(GL.DEPTH_WRITEMASK, writeDepth);
    const frontStencil = getInt(g.glGetIntegerv, GL.STENCIL_WRITEMASK);
    const backStencil = getInt(g.glGetIntegerv, GL.STENCIL_BACK_WRITEMASK);
    const drawBuffer = getInt(g.glGetIntegerv, GL.DRAW_BUFFER0);
    const scissor = g.glIsEnabled(GL.SCISSOR_TEST);

    if (scissor) g.glDisable(GL.SCISSOR_TEST);
    if (drawBuffer !== GL.COLOR_ATTACHMENT0) g.glDrawBuffers(1, new Uint32Array([GL.COLOR_ATTACHMENT0]));
    g.glColorMask(1, 1, 1, 1);
    g.glClearBufferfv(GL.COLOR, 0, new Float32Array(4));
    g.glColorMask(colors[0], colors[1], colors[2], colors[3]);
    if (drawBuffer !== GL.COLOR_ATTACHMENT0) g.glDrawBuffers(1, new Uint32Array([drawBuffer]));
    if (this._attrs.depth || this._attrs.stencil) {
      g.glDepthMask(1);
      g.glStencilMask(0xffff_ffff);
      g.glClearBufferfi(GL.DEPTH_STENCIL, 0, 1, 0);
      g.glDepthMask(writeDepth[0]);
      g.glStencilMaskSeparate(GL.FRONT, frontStencil >>> 0);
      g.glStencilMaskSeparate(GL.BACK, backStencil >>> 0);
    }
    if (scissor) g.glEnable(GL.SCISSOR_TEST);
  }

  // The default framebuffer, resolved if multisampled, bound for reading; returns what to restore.
  _readDefault() {
    const g = gl();
    const read = getInt(g.glGetIntegerv, GL.READ_FRAMEBUFFER_BINDING);
    const draw = getInt(g.glGetIntegerv, GL.DRAW_FRAMEBUFFER_BINDING);
    if (this._samples) {
      // Blits are scissored.
      const scissor = g.glIsEnabled(GL.SCISSOR_TEST);
      if (scissor) g.glDisable(GL.SCISSOR_TEST);
      const [w, h] = this._size;
      g.glBindFramebuffer(GL.READ_FRAMEBUFFER, this._fbo);
      g.glBindFramebuffer(GL.DRAW_FRAMEBUFFER, this._resolveFbo!);
      g.glBlitFramebuffer(0, 0, w, h, 0, 0, w, h, GL.COLOR_BUFFER_BIT, GL.NEAREST);
      if (scissor) g.glEnable(GL.SCISSOR_TEST);
    }
    g.glBindFramebuffer(GL.READ_FRAMEBUFFER, this._samples ? this._resolveFbo! : this._fbo);
    return () => {
      g.glBindFramebuffer(GL.READ_FRAMEBUFFER, read);
      g.glBindFramebuffer(GL.DRAW_FRAMEBUFFER, draw);
    };
  }

  /** The drawing buffer for the host: straight-alpha RGBA rows, top first. */
  _snapshot() {
    use(this);
    const g = gl();
    this._resizeDrawingBuffer();
    const [width, height] = this._size;
    const restore = this._readDefault();
    const pack = getInt(g.glGetIntegerv, GL.PIXEL_PACK_BUFFER_BINDING);
    const alignment = getInt(g.glGetIntegerv, GL.PACK_ALIGNMENT);
    if (pack) g.glBindBuffer(GL.PIXEL_PACK_BUFFER, 0);
    g.glPixelStorei(GL.PACK_ALIGNMENT, 4);
    const raw = new Uint8Array(width * height * 4);
    g.glReadPixels(0, 0, width, height, GL.RGBA, GL.UNSIGNED_BYTE, raw);
    g.glPixelStorei(GL.PACK_ALIGNMENT, alignment);
    if (pack) g.glBindBuffer(GL.PIXEL_PACK_BUFFER, pack);
    restore();
    const data = flipRows(raw, width * 4, height);
    if (this._attrs.alpha && this._attrs.premultipliedAlpha) {
      for (let i = 0; i < data.length; i += 4) {
        const a = data[i + 3];
        if (a && a < 255) for (let c = i; c < i + 3; c++) data[c] = Math.min(255, Math.round((data[c] * 255) / a));
      }
    }
    // shortcut: the buffer is kept after it's shown, as with `preserveDrawingBuffer: true`; apps clear each frame anyway.
    return { width, height, data };
  }

  _drew() {
    if (this._defaultBound !== false) this.canvas.dom.paint(this.canvas);
  }

  _wrap<T extends WebGLObject>(Class: ResourceClass<T>, id: number): T | null {
    if (!id) return null;
    const key = Class.name;
    let byId = this._objects.get(key);
    if (!byId) this._objects.set(key, (byId = new Map()));
    let o = byId.get(id);
    if (!o) byId.set(id, (o = new Class(this, id)));
    return o as T;
  }
  _forget(o: WebGLObject) {
    this._objects.get(o.constructor.name)?.delete(o._id);
  }
  _create<T extends WebGLObject>(Class: ResourceClass<T>, gen: () => number) {
    use(this);
    return this._wrap(Class, gen());
  }
  _delete(o: WebGLObject | null, fn: (id: number) => void) {
    if (!o || o._deleted) return;
    use(this);
    o._deleted = true;
    fn(o._id);
    this._forget(o);
  }

  getContextAttributes() {
    return { ...this._attrs };
  }
  isContextLost() {
    return false;
  }
  getError() {
    use(this);
    return gl().glGetError();
  }
  getSupportedExtensions() {
    return Object.keys(this._extensionTable());
  }
  getExtension(name: "OES_vertex_array_object"): VertexArrayExtension | null;
  getExtension(name: string): object | null;
  getExtension(name: string): object | null {
    const make = (this._extensionTable() as Record<string, () => object>)[name];
    if (!make) return null;
    if (!this._extensions.has(name)) this._extensions.set(name, make());
    return this._extensions.get(name) ?? null;
  }
  _extensionTable() {
    const constants = <Name extends keyof typeof EXTENSIONS>(name: Name) => ({ ...EXTENSIONS[name] });
    const common = {
      EXT_texture_filter_anisotropic: () => constants("EXT_texture_filter_anisotropic"),
      WEBGL_debug_renderer_info: () => constants("WEBGL_debug_renderer_info"),
      WEBGL_compressed_texture_s3tc: () => constants("WEBGL_compressed_texture_s3tc"),
      WEBGL_lose_context: () => ({ loseContext() {}, restoreContext() {} }),
      OES_texture_float_linear: () => ({}),
      EXT_float_blend: () => ({}),
    };
    if (this._version === 2) return { ...common, EXT_color_buffer_float: () => ({}), EXT_color_buffer_half_float: () => constants("EXT_color_buffer_half_float") };
    const gl1 = this;
    return {
      ...common,
      ANGLE_instanced_arrays: () => ({
        ...constants("ANGLE_instanced_arrays"),
        drawArraysInstancedANGLE: (...a: Parameters<WebGLRenderingContextBase["_drawArraysInstanced"]>) => gl1._drawArraysInstanced(...a),
        drawElementsInstancedANGLE: (...a: Parameters<WebGLRenderingContextBase["_drawElementsInstanced"]>) => gl1._drawElementsInstanced(...a),
        vertexAttribDivisorANGLE: (i: number, d: number) => (use(gl1), gl().glVertexAttribDivisor(i, d)),
      }),
      OES_vertex_array_object: (): VertexArrayExtension => ({
        ...constants("OES_vertex_array_object"),
        createVertexArrayOES: () => gl1._createVertexArray(),
        deleteVertexArrayOES: (v: WebGLVertexArrayObject | null) => gl1._deleteVertexArray(v),
        isVertexArrayOES: (v: WebGLVertexArrayObject | null) => gl1._isVertexArray(v),
        bindVertexArrayOES: (v: WebGLVertexArrayObject | null) => gl1._bindVertexArray(v),
      }),
      WEBGL_draw_buffers: () => ({ ...constants("WEBGL_draw_buffers"), drawBuffersWEBGL: (b: ArrayLike<number>) => gl1._drawBuffers(b) }),
      OES_element_index_uint: () => ({}),
      OES_texture_float: () => ({}),
      OES_texture_half_float: () => constants("OES_texture_half_float"),
      OES_texture_half_float_linear: () => ({}),
      OES_standard_derivatives: () => constants("OES_standard_derivatives"),
      WEBGL_depth_texture: () => constants("WEBGL_depth_texture"),
      EXT_blend_minmax: () => constants("EXT_blend_minmax"),
      EXT_shader_texture_lod: () => ({}),
      EXT_frag_depth: () => ({}),
      EXT_sRGB: () => constants("EXT_sRGB"),
    };
  }

  getParameter(pname: number) {
    use(this);
    const g = gl();
    switch (pname) {
      case GL.VENDOR:
        return "WebKit";
      case GL.RENDERER:
        return "WebKit WebGL";
      case GL.VERSION:
        return this._version === 2 ? "WebGL 2.0 (OpenGL ES 3.0 gpuijs)" : "WebGL 1.0 (OpenGL ES 2.0 gpuijs)";
      case GL.SHADING_LANGUAGE_VERSION:
        return this._version === 2 ? "WebGL GLSL ES 3.00 (gpuijs)" : "WebGL GLSL ES 1.0 (gpuijs)";
      case UNMASKED_VENDOR:
        return new CString(g.glGetString(GL.VENDOR)).toString();
      case UNMASKED_RENDERER:
        return new CString(g.glGetString(GL.RENDERER)).toString();
      case UNPACK_FLIP_Y:
        return this._unpack.flipY;
      case UNPACK_PREMULTIPLY_ALPHA:
        return this._unpack.premultiply;
      case UNPACK_COLORSPACE_CONVERSION:
        return this._unpack.colorspace;
      case MAX_CLIENT_WAIT_TIMEOUT:
        return 0;
      case GL.MAX_ELEMENT_INDEX:
        return 2 ** 32 - 1;
      case GL.COLOR_WRITEMASK: {
        const v = new Uint8Array(4);
        g.glGetBooleanv(pname, v);
        return [...v].map(Boolean);
      }
      case GL.COMPRESSED_TEXTURE_FORMATS:
        return new Uint32Array(this._extensions.has("WEBGL_compressed_texture_s3tc") ? Object.values(EXTENSIONS.WEBGL_compressed_texture_s3tc) : []);
      case GL.READ_BUFFER:
        return this._defaultBound !== false ? BACK : getInt(g.glGetIntegerv, pname);
    }
    if (pname >= GL.DRAW_BUFFER0 && pname <= GL.DRAW_BUFFER15 && this._defaultBound !== false) return pname === GL.DRAW_BUFFER0 ? BACK : GL.NONE;
    const Class = BINDINGS[pname];
    if (Class) {
      const id = getInt(g.glGetIntegerv, pname);
      if (Class === WebGLFramebuffer && (id === this._fbo || id === this._resolveFbo)) return null;
      if (Class === WebGLVertexArrayObject && id === this._vao) return null;
      return this._wrap(Class, id);
    }
    if (BOOLEANS.has(pname)) {
      const v = new Uint8Array(1);
      g.glGetBooleanv(pname, v);
      return Boolean(v[0]);
    }
    if (FLOATS.has(pname)) {
      const v = new Float32Array(1);
      g.glGetFloatv(pname, v);
      return v[0];
    }
    if (INT64S.has(pname)) {
      const v = new BigInt64Array(1);
      g.glGetInteger64v(pname, v);
      return Number(v[0]);
    }
    const vector = VECTORS[pname];
    if (vector) {
      const [Type, n] = vector;
      const v = new Type(n);
      (Type === Float32Array ? g.glGetFloatv : g.glGetIntegerv)(pname, v);
      return v;
    }
    return getInt(g.glGetIntegerv, pname);
  }

  // Objects
  createBuffer() {
    return this._create(WebGLBuffer, () => genOne(gl().glGenBuffers));
  }
  createFramebuffer() {
    return this._create(WebGLFramebuffer, () => genOne(gl().glGenFramebuffers));
  }
  createRenderbuffer() {
    return this._create(WebGLRenderbuffer, () => genOne(gl().glGenRenderbuffers));
  }
  createTexture() {
    return this._create(WebGLTexture, () => genOne(gl().glGenTextures));
  }
  createProgram() {
    return this._create(WebGLProgram, () => gl().glCreateProgram());
  }
  createShader(type: number) {
    const shader = this._create(WebGLShader, () => gl().glCreateShader(type));
    if (shader) shader._type = type;
    return shader;
  }
  deleteBuffer(o: WebGLBuffer | null) {
    this._delete(o, (id) => deleteOne(gl().glDeleteBuffers, id));
  }
  deleteFramebuffer(o: WebGLFramebuffer | null) {
    this._delete(o, (id) => deleteOne(gl().glDeleteFramebuffers, id));
  }
  deleteRenderbuffer(o: WebGLRenderbuffer | null) {
    this._delete(o, (id) => deleteOne(gl().glDeleteRenderbuffers, id));
  }
  deleteTexture(o: WebGLTexture | null) {
    this._delete(o, (id) => deleteOne(gl().glDeleteTextures, id));
  }
  deleteProgram(o: WebGLProgram | null) {
    this._delete(o, (id) => gl().glDeleteProgram(id));
  }
  deleteShader(o: WebGLShader | null) {
    this._delete(o, (id) => gl().glDeleteShader(id));
  }
  _is(o: unknown, Class: ResourceClass, fn: (id: number) => number) {
    if (!(o instanceof Class) || o._deleted || o._ctx !== this) return false;
    use(this);
    return Boolean(fn(o._id));
  }
  isBuffer(o: WebGLBuffer | null) {
    return this._is(o, WebGLBuffer, gl().glIsBuffer);
  }
  isFramebuffer(o: WebGLFramebuffer | null) {
    return this._is(o, WebGLFramebuffer, gl().glIsFramebuffer);
  }
  isRenderbuffer(o: WebGLRenderbuffer | null) {
    return this._is(o, WebGLRenderbuffer, gl().glIsRenderbuffer);
  }
  isTexture(o: WebGLTexture | null) {
    return this._is(o, WebGLTexture, gl().glIsTexture);
  }
  isProgram(o: WebGLProgram | null) {
    return this._is(o, WebGLProgram, gl().glIsProgram);
  }
  isShader(o: WebGLShader | null) {
    return this._is(o, WebGLShader, gl().glIsShader);
  }

  // Bindings
  bindBuffer(target: number, buffer: WebGLBuffer | null) {
    use(this);
    gl().glBindBuffer(target, buffer?._id ?? 0);
  }
  bindFramebuffer(target: number, framebuffer: WebGLFramebuffer | null) {
    use(this);
    gl().glBindFramebuffer(target, framebuffer?._id ?? this._fbo);
    if (target !== GL.READ_FRAMEBUFFER) this._defaultBound = !framebuffer;
  }
  bindRenderbuffer(target: number, renderbuffer: WebGLRenderbuffer | null) {
    use(this);
    gl().glBindRenderbuffer(target, renderbuffer?._id ?? 0);
  }
  bindTexture(target: number, texture: WebGLTexture | null) {
    use(this);
    gl().glBindTexture(target, texture?._id ?? 0);
  }
  _bindVertexArray(vao: WebGLVertexArrayObject | null) {
    use(this);
    gl().glBindVertexArray(vao?._id ?? this._vao);
  }
  _createVertexArray() {
    return this._create(WebGLVertexArrayObject, () => genOne(gl().glGenVertexArrays));
  }
  _deleteVertexArray(o: WebGLVertexArrayObject | null) {
    this._delete(o, (id) => deleteOne(gl().glDeleteVertexArrays, id));
  }
  _isVertexArray(o: WebGLVertexArrayObject | null) {
    return this._is(o, WebGLVertexArrayObject, gl().glIsVertexArray);
  }

  // State
  clearColor(r: number, g: number, b: number, a: number) {
    use(this);
    gl().glClearColor(r, g, b, a);
  }
  clearDepth(depth: number) {
    use(this);
    gl().glClearDepth(depth);
  }
  depthRange(near: number, far: number) {
    use(this);
    gl().glDepthRange(near, far);
  }
  colorMask(r: boolean, g: boolean, b: boolean, a: boolean) {
    use(this);
    gl().glColorMask(+!!r, +!!g, +!!b, +!!a);
  }
  depthMask(flag: boolean) {
    use(this);
    gl().glDepthMask(+!!flag);
  }
  sampleCoverage(value: number, invert: boolean) {
    use(this);
    gl().glSampleCoverage(value, +!!invert);
  }
  // Core GL draws only 1px lines.
  lineWidth(width: number) {
    use(this);
    gl().glLineWidth(Math.min(1, Math.max(0, width)));
  }
  isEnabled(cap: number) {
    use(this);
    return Boolean(gl().glIsEnabled(cap));
  }
  pixelStorei(pname: number, param: number | boolean) {
    if (pname === UNPACK_FLIP_Y) return void (this._unpack.flipY = Boolean(param));
    if (pname === UNPACK_PREMULTIPLY_ALPHA) return void (this._unpack.premultiply = Boolean(param));
    if (pname === UNPACK_COLORSPACE_CONVERSION) return void (this._unpack.colorspace = param);
    use(this);
    gl().glPixelStorei(pname, Number(param));
  }

  // Drawing
  clear(mask: number) {
    use(this);
    gl().glClear(mask);
    this._drew();
  }
  drawArrays(mode: number, first: number, count: number) {
    use(this);
    gl().glDrawArrays(mode, first, count);
    this._drew();
  }
  drawElements(mode: number, count: number, type: number, offset: number) {
    use(this);
    gl().glDrawElements(mode, count, type, bufferPointer(offset));
    this._drew();
  }
  _drawArraysInstanced(mode: number, first: number, count: number, instances: number) {
    use(this);
    gl().glDrawArraysInstanced(mode, first, count, instances);
    this._drew();
  }
  _drawElementsInstanced(mode: number, count: number, type: number, offset: number, instances: number) {
    use(this);
    gl().glDrawElementsInstanced(mode, count, type, bufferPointer(offset), instances);
    this._drew();
  }
  // To the default framebuffer, WebGL's BACK is its one color attachment.
  _drawBuffers(buffers: ArrayLike<number>) {
    use(this);
    const list = Uint32Array.from(buffers, (b) => (b === BACK ? GL.COLOR_ATTACHMENT0 : b));
    gl().glDrawBuffers(list.length, list);
  }

  // Buffers
  bufferData(target: number, data: number | ArrayBufferLike | ArrayBufferView | null, usage: number, srcOffset = 0, length = 0) {
    use(this);
    if (typeof data === "number") return void gl().glBufferData(target, data, null, usage);
    const view = isTypedArray(data) ? slice(data, srcOffset, length) : data;
    const b = bytes(view);
    gl().glBufferData(target, b.byteLength, b.byteLength ? b : null, usage);
  }
  bufferSubData(target: number, offset: number, data: ArrayBufferLike | ArrayBufferView, srcOffset = 0, length = 0) {
    use(this);
    const b = bytes(isTypedArray(data) ? slice(data, srcOffset, length) : data);
    if (b.byteLength) gl().glBufferSubData(target, offset, b.byteLength, b);
  }
  getBufferParameter(target: number, pname: number) {
    use(this);
    return getInt(gl().glGetBufferParameteriv, target, pname);
  }

  // Shaders and programs
  shaderSource(shader: WebGLShader, source: string) {
    use(this);
    shader._source = String(source);
    const text = cstr(translateShader(source, shader._type === GL.VERTEX_SHADER));
    gl().glShaderSource(shader._id, 1, new BigUint64Array([BigInt(ptr(text))]), null);
  }
  getShaderSource(shader: WebGLShader | null) {
    return shader?._source ?? null;
  }
  compileShader(shader: WebGLShader) {
    use(this);
    gl().glCompileShader(shader._id);
  }
  getShaderParameter(shader: WebGLShader, pname: number) {
    use(this);
    if (pname === GL.SHADER_TYPE) return shader._type;
    const v = getInt(gl().glGetShaderiv, shader._id, pname);
    return SHADER_BOOLEANS.has(pname) ? Boolean(v) : v;
  }
  _log(id: number, getiv: Natives["glGetProgramiv"], getLog: Natives["glGetProgramInfoLog"]) {
    use(this);
    const n = getInt(getiv, id, INFO_LOG_LENGTH);
    if (!n) return "";
    const out = new Uint8Array(n);
    getLog(id, n, null, out);
    return Buffer.from(out.subarray(0, n - 1)).toString();
  }
  getShaderInfoLog(shader: WebGLShader) {
    return this._log(shader._id, gl().glGetShaderiv, gl().glGetShaderInfoLog);
  }
  getProgramInfoLog(program: WebGLProgram) {
    return this._log(program._id, gl().glGetProgramiv, gl().glGetProgramInfoLog);
  }
  attachShader(program: WebGLProgram, shader: WebGLShader) {
    use(this);
    gl().glAttachShader(program._id, shader._id);
  }
  detachShader(program: WebGLProgram, shader: WebGLShader) {
    use(this);
    gl().glDetachShader(program._id, shader._id);
  }
  getAttachedShaders(program: WebGLProgram) {
    use(this);
    const ids = new Uint32Array(16);
    gl().glGetAttachedShaders(program._id, 16, one, ids);
    return [...ids.subarray(0, one[0])].map((id) => this._wrap(WebGLShader, id));
  }
  linkProgram(program: WebGLProgram) {
    use(this);
    gl().glLinkProgram(program._id);
  }
  validateProgram(program: WebGLProgram) {
    use(this);
    gl().glValidateProgram(program._id);
  }
  useProgram(program: WebGLProgram | null) {
    use(this);
    gl().glUseProgram(program?._id ?? 0);
  }
  getProgramParameter(program: WebGLProgram, pname: number) {
    use(this);
    const v = getInt(gl().glGetProgramiv, program._id, pname);
    return PROGRAM_BOOLEANS.has(pname) ? Boolean(v) : v;
  }
  bindAttribLocation(program: WebGLProgram, index: number, name: string) {
    use(this);
    gl().glBindAttribLocation(program._id, index, cstr(name));
  }
  getAttribLocation(program: WebGLProgram, name: string) {
    use(this);
    return gl().glGetAttribLocation(program._id, cstr(name));
  }
  getUniformLocation(program: WebGLProgram, name: string) {
    use(this);
    const id = gl().glGetUniformLocation(program._id, cstr(name));
    return id < 0 ? null : new WebGLUniformLocation(program, id, name);
  }
  _active(fn: Natives["glGetActiveAttrib"], program: WebGLProgram, index: number) {
    use(this);
    const name = new Uint8Array(512);
    const size = new Int32Array(1);
    const type = new Uint32Array(1);
    fn(program._id, index, 512, one, size, type, name);
    if (!one[0] && !size[0]) return null;
    return new WebGLActiveInfo(Buffer.from(name.subarray(0, one[0])).toString(), size[0], type[0]);
  }
  getActiveAttrib(program: WebGLProgram, index: number) {
    return this._active(gl().glGetActiveAttrib, program, index);
  }
  getActiveUniform(program: WebGLProgram, index: number) {
    return this._active(gl().glGetActiveUniform, program, index);
  }
  getShaderPrecisionFormat(shaderType: number, precisionType: number) {
    use(this);
    const range = new Int32Array(2);
    gl().glGetShaderPrecisionFormat(shaderType, precisionType, range, one);
    return new WebGLShaderPrecisionFormat(range[0], range[1], one[0]);
  }
  // A uniform's value: its type comes from the program's active uniforms.
  getUniform(program: WebGLProgram, location: WebGLUniformLocation) {
    use(this);
    const count = getInt(gl().glGetProgramiv, program._id, GL.ACTIVE_UNIFORMS);
    const base = location._name.replace(/\[0\]$/, "");
    let type: number = GL.FLOAT;
    for (let i = 0; i < count; i++) {
      const info = this.getActiveUniform(program, i);
      if (info && info.name.replace(/\[0\]$/, "") === base.replace(/\[\d+\]$/, "")) type = info.type;
    }
    const [n, Kind] = UNIFORM_SHAPES[type] ?? [1, "f"];
    const out = Kind === "f" ? new Float32Array(16) : Kind === "u" ? new Uint32Array(16) : new Int32Array(16);
    (Kind === "f" ? gl().glGetUniformfv : Kind === "u" ? gl().glGetUniformuiv : gl().glGetUniformiv)(program._id, location._id, out);
    if (Kind === "b") return n === 1 ? Boolean(out[0]) : [...out.subarray(0, n)].map(Boolean);
    return n === 1 ? out[0] : out.slice(0, n);
  }

  // Uniforms: a null location is ignored, as in WebGL.
  _uniform(fn: (id: number, ...values: number[]) => void, location: WebGLUniformLocation | null, ...v: number[]) {
    if (!location) return;
    use(this);
    fn(location._id, ...v);
  }
  _uniformv(fn: NativeArray, Type: UniformArray, size: number, location: WebGLUniformLocation | null, data: UniformValues, srcOffset = 0, length = 0) {
    if (!location) return;
    use(this);
    const values = slice(data instanceof Type ? data : Type.from(data), srcOffset, length);
    fn(location._id, Math.floor(values.length / size), values);
  }
  _uniformMatrix(fn: Natives["glUniformMatrix2fv"], size: number, location: WebGLUniformLocation | null, transpose: boolean, data: UniformValues, srcOffset = 0, length = 0) {
    if (!location) return;
    use(this);
    const values = slice(data instanceof Float32Array ? data : Float32Array.from(data), srcOffset, length);
    fn(location._id, Math.floor(values.length / size), +!!transpose, values);
  }

  // Vertex attributes
  vertexAttribPointer(index: number, size: number, type: number, normalized: boolean, stride: number, offset: number) {
    use(this);
    gl().glVertexAttribPointer(index, size, type, +!!normalized, stride, bufferPointer(offset));
  }
  getVertexAttrib(index: number, pname: number) {
    use(this);
    const g = gl();
    if (pname === GL.CURRENT_VERTEX_ATTRIB) {
      const v = new Float32Array(4);
      g.glGetVertexAttribfv(index, pname, v);
      return v;
    }
    const v = getInt(g.glGetVertexAttribiv, index, pname);
    if (pname === GL.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING) return this._wrap(WebGLBuffer, v);
    if ([GL.VERTEX_ATTRIB_ARRAY_ENABLED, GL.VERTEX_ATTRIB_ARRAY_NORMALIZED, GL.VERTEX_ATTRIB_ARRAY_INTEGER].includes(pname)) return Boolean(v);
    return v;
  }
  getVertexAttribOffset(index: number, pname: number) {
    use(this);
    const v = new BigUint64Array(1);
    gl().glGetVertexAttribPointerv(index, pname, v);
    return Number(v[0]);
  }

  // Textures
  texParameteri(target: number, pname: number, param: number) {
    use(this);
    gl().glTexParameteri(target, pname, param);
  }
  texParameterf(target: number, pname: number, param: number) {
    use(this);
    gl().glTexParameterf(target, pname, param);
  }
  getTexParameter(target: number, pname: number) {
    use(this);
    if (pname === MAX_ANISOTROPY || pname === GL.TEXTURE_MIN_LOD || pname === GL.TEXTURE_MAX_LOD) {
      const v = new Float32Array(1);
      gl().glGetTexParameterfv(target, pname, v);
      return v[0];
    }
    const v = getInt(gl().glGetTexParameteriv, target, pname);
    return pname === GL.TEXTURE_IMMUTABLE_FORMAT ? Boolean(v) : v;
  }
  // The unpack state an upload of our own pixels needs: tight rows, nothing skipped, no buffer.
  _ownUnpack(run: () => void) {
    const g = gl();
    const saved = [GL.UNPACK_ALIGNMENT, GL.UNPACK_ROW_LENGTH, GL.UNPACK_SKIP_ROWS, GL.UNPACK_SKIP_PIXELS, GL.UNPACK_IMAGE_HEIGHT, GL.UNPACK_SKIP_IMAGES].map((p) => [p, getInt(g.glGetIntegerv, p)]);
    const buffer = getInt(g.glGetIntegerv, GL.PIXEL_UNPACK_BUFFER_BINDING);
    if (buffer) g.glBindBuffer(GL.PIXEL_UNPACK_BUFFER, 0);
    for (const [p] of saved) g.glPixelStorei(p, p === GL.UNPACK_ALIGNMENT ? 1 : 0);
    run();
    for (const [p, v] of saved) g.glPixelStorei(p, v);
    if (buffer) g.glBindBuffer(GL.PIXEL_UNPACK_BUFFER, buffer);
  }
  // Array pixels with WebGL's unpack flags applied (they apply to arrays too).
  _unpackArray(data: TypedArray | null, width: number, height: number, format: number, type: number, depth = 1) {
    if (!data || (!this._unpack.flipY && !this._unpack.premultiply)) return data;
    let out = bytes(data);
    if (this._unpack.premultiply && format === GL.RGBA && type === GL.UNSIGNED_BYTE) out = premultiply(out);
    if (this._unpack.flipY) {
      const alignment = getInt(gl().glGetIntegerv, GL.UNPACK_ALIGNMENT);
      const row = Math.ceil((width * pixelBytes(format, type)) / alignment) * alignment;
      const image = row * height;
      const flipped = new Uint8Array(out.length);
      for (let z = 0; z < depth; z++) flipped.set(flipRows(out.subarray(z * image, (z + 1) * image), row, height), z * image);
      out = flipped;
    }
    return out;
  }
  // A DOM source's pixels as `format`/`type` wants them, flipped and premultiplied as asked.
  _sourceData(source: TextureSource, format: number, type: number) {
    let { width, height, data } = sourcePixels(source);
    if (this._unpack.premultiply) data = premultiply(data);
    if (this._unpack.flipY) data = flipRows(data, width * 4, height);
    return { width, height, data: convertPixels(data, format, type) };
  }
  _swizzle(target: number, swizzle: readonly number[] | null) {
    const t = target >= GL.TEXTURE_CUBE_MAP_POSITIVE_X && target <= GL.TEXTURE_CUBE_MAP_NEGATIVE_Z ? GL.TEXTURE_CUBE_MAP : target;
    const values = swizzle ?? [RED, GREEN, BLUE, GL.ALPHA];
    TEXTURE_SWIZZLE.forEach((p, i) => gl().glTexParameteri(t, p, values[i]));
  }
  texImage2D(target: number, level: number, internalformat: number, ...rest: TextureImage2DArgs) {
    use(this);
    const g = gl();
    if (rest.length === 3) {
      // (format, type, source)
      const [format, type, source] = rest;
      const [ifmt, fmt, ty, swizzle] = coreFormat(internalformat, format, type);
      const { width, height, data } = this._sourceData(source, fmt === RED || fmt === RG ? format : fmt, ty);
      this._ownUnpack(() => g.glTexImage2D(target, level, ifmt, width, height, 0, fmt, ty, data));
      if (level === 0) this._swizzle(target, swizzle);
      return;
    }
    const [width, height, border, format, type, pixels, srcOffset = 0] = rest;
    const [ifmt, fmt, ty, swizzle] = coreFormat(internalformat, format, type);
    if (pixels != null && typeof pixels === "object" && !ArrayBuffer.isView(pixels)) {
      const { data } = this._sourceData(pixels, fmt === RED || fmt === RG ? format : fmt, ty);
      this._ownUnpack(() => g.glTexImage2D(target, level, ifmt, width, height, border, fmt, ty, data));
    } else {
      const data = typeof pixels === "number" ? pixels : this._unpackArray(pixels && slice(pixels, srcOffset), width, height, format, type);
      g.glTexImage2D(target, level, ifmt, width, height, border, fmt, ty, bufferPointer(data ?? null));
    }
    if (level === 0) this._swizzle(target, swizzle);
  }
  texSubImage2D(target: number, level: number, xoffset: number, yoffset: number, ...rest: TextureSubImage2DArgs) {
    use(this);
    const g = gl();
    if (rest.length === 3) {
      const [format, type, source] = rest;
      const [, fmt, ty] = coreFormat(format, format, type);
      const { width, height, data } = this._sourceData(source, format, ty);
      return this._ownUnpack(() => g.glTexSubImage2D(target, level, xoffset, yoffset, width, height, fmt, ty, data));
    }
    const [width, height, format, type, pixels, srcOffset = 0] = rest;
    const [, fmt, ty] = coreFormat(format, format, type);
    if (pixels != null && typeof pixels === "object" && !ArrayBuffer.isView(pixels)) {
      const { data } = this._sourceData(pixels, format, ty);
      return this._ownUnpack(() => g.glTexSubImage2D(target, level, xoffset, yoffset, width, height, fmt, ty, data));
    }
    const data = typeof pixels === "number" ? pixels : this._unpackArray(slice(pixels, srcOffset), width, height, format, type);
    g.glTexSubImage2D(target, level, xoffset, yoffset, width, height, fmt, ty, bufferPointer(data));
  }
  compressedTexImage2D(target: number, level: number, internalformat: number, width: number, height: number, border: number, data: number | TypedArray, srcOffset = 0, length = 0) {
    use(this);
    if (typeof data === "number") return void gl().glCompressedTexImage2D(target, level, internalformat, width, height, border, data, bufferPointer(srcOffset));
    const b = bytes(slice(data, srcOffset, length));
    gl().glCompressedTexImage2D(target, level, internalformat, width, height, border, b.byteLength, b);
  }
  compressedTexSubImage2D(target: number, level: number, x: number, y: number, width: number, height: number, format: number, data: number | TypedArray, srcOffset = 0, length = 0) {
    use(this);
    if (typeof data === "number") return void gl().glCompressedTexSubImage2D(target, level, x, y, width, height, format, data, bufferPointer(srcOffset));
    const b = bytes(slice(data, srcOffset, length));
    gl().glCompressedTexSubImage2D(target, level, x, y, width, height, format, b.byteLength, b);
  }

  // Framebuffers and renderbuffers
  framebufferTexture2D(target: number, attachment: number, textarget: number, texture: WebGLTexture | null, level: number) {
    use(this);
    gl().glFramebufferTexture2D(target, attachment, textarget, texture?._id ?? 0, level);
  }
  framebufferRenderbuffer(target: number, attachment: number, renderbuffertarget: number, renderbuffer: WebGLRenderbuffer | null) {
    use(this);
    gl().glFramebufferRenderbuffer(target, attachment, renderbuffertarget, renderbuffer?._id ?? 0);
  }
  // WebGL1's DEPTH_STENCIL renderbuffer is a packed 24/8 one.
  renderbufferStorage(target: number, internalformat: number, width: number, height: number) {
    use(this);
    gl().glRenderbufferStorage(target, internalformat === GL.DEPTH_STENCIL ? GL.DEPTH24_STENCIL8 : internalformat, width, height);
  }
  getRenderbufferParameter(target: number, pname: number) {
    use(this);
    return getInt(gl().glGetRenderbufferParameteriv, target, pname);
  }
  getFramebufferAttachmentParameter(target: number, attachment: number, pname: number) {
    use(this);
    // The default framebuffer's attachments have WebGL names.
    const bound = this._defaultBound !== false || target === GL.READ_FRAMEBUFFER;
    const a = bound && attachment === BACK ? GL.COLOR_ATTACHMENT0 : bound && attachment === GL.DEPTH ? GL.DEPTH_ATTACHMENT : bound && attachment === GL.STENCIL ? GL.STENCIL_ATTACHMENT : attachment;
    const v = getInt(gl().glGetFramebufferAttachmentParameteriv, target, a, pname);
    if (pname !== GL.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME) return v;
    const kind = getInt(gl().glGetFramebufferAttachmentParameteriv, target, a, GL.FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE);
    return this._wrap(kind === GL.TEXTURE ? WebGLTexture : WebGLRenderbuffer, v);
  }
  checkFramebufferStatus(target: number) {
    use(this);
    return gl().glCheckFramebufferStatus(target);
  }
  // Reading the default framebuffer reads its resolved pixels.
  readPixels(x: number, y: number, width: number, height: number, format: number, type: number, dst: number | TypedArray, dstOffset = 0) {
    use(this);
    const g = gl();
    const restore = getInt(g.glGetIntegerv, GL.READ_FRAMEBUFFER_BINDING) === this._fbo ? this._readDefault() : null;
    g.glReadPixels(x, y, width, height, format, type, bufferPointer(typeof dst === "number" ? dst : slice(dst, dstOffset)));
    restore?.();
  }
}

// Methods that pass their numbers straight through to the GL function of the same name.
const STRAIGHT = [
  "activeTexture", "blendColor", "blendEquation", "blendEquationSeparate", "blendFunc", "blendFuncSeparate",
  "clearStencil", "cullFace", "depthFunc", "disable", "disableVertexAttribArray", "enable",
  "enableVertexAttribArray", "finish", "flush", "frontFace", "generateMipmap", "hint",
  "polygonOffset", "scissor", "stencilFunc", "stencilFuncSeparate", "stencilMask", "stencilMaskSeparate",
  "stencilOp", "stencilOpSeparate", "viewport", "vertexAttrib1f", "vertexAttrib2f", "vertexAttrib3f",
  "vertexAttrib4f", "copyTexImage2D", "copyTexSubImage2D",
] as const;

type StraightName = (typeof STRAIGHT)[number];
type StraightMethods = { [Name in StraightName]: Natives[`gl${Capitalize<Name>}`] };

const basePrototype = WebGLRenderingContextBase.prototype as unknown as Prototype;
for (const name of STRAIGHT) {
  const symbol = `gl${name[0].toUpperCase()}${name.slice(1)}` as `gl${Capitalize<StraightName>}`;
  basePrototype[name] = function (this: WebGLRenderingContextBase, ...args: number[]) {
    use(this);
    // These scalar calls use the public method's arity and names.
    return (gl()[symbol] as (...args: number[]) => void)(...args);
  };
}

installUniforms(basePrototype, "f", Float32Array);
installUniforms(basePrototype, "i", Int32Array);
for (const n of COMPONENT_COUNTS) {
  basePrototype[`vertexAttrib${n}fv`] = function (this: WebGLRenderingContextBase, index: number, values: UniformValues) {
    use(this);
    gl()[`glVertexAttrib${n}fv`](index, values instanceof Float32Array ? values : Float32Array.from(values));
  };
}

for (const [shape, size] of MATRIX_SHAPES) {
  basePrototype[`uniformMatrix${shape}fv`] = function (this: WebGLRenderingContextBase, location: WebGLUniformLocation | null, transpose: boolean, data: UniformValues, srcOffset?: number, length?: number) {
    this._uniformMatrix(gl()[`glUniformMatrix${shape}fv`], size, location, transpose, data, srcOffset, length);
  };
}

export interface WebGLRenderingContextBase extends StraightMethods, ScalarUniforms<"f" | "i">, VectorUniforms<"f" | "i">, MatrixUniforms, VectorAttributes {}

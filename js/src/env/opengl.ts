import { FFIType, dlopen, type FFIFunction, type FFITypeToArgsType, type FFITypeToReturnsType, type Pointer } from "bun:ffi";

// Arguments and result: u u32, i i32, f f32, d f64, b u8 (GLboolean), p pointer, l i64, q u64.
const SIGNATURES = `
CGLChoosePixelFormat ppp:i|CGLCreateContext ppp:i|CGLSetCurrentContext p:i|CGLDestroyContext p:i|CGLDestroyPixelFormat p:i
glActiveTexture u|glAttachShader uu|glBeginQuery uu|glBeginTransformFeedback u|glBindAttribLocation uup|glBindBuffer uu
glBindBufferBase uuu|glBindBufferRange uuull|glBindFramebuffer uu|glBindRenderbuffer uu|glBindSampler uu|glBindTexture uu
glBindTransformFeedback uu|glBindVertexArray u|glBlendColor ffff|glBlendEquation u|glBlendEquationSeparate uu|glBlendFunc uu
glBlendFuncSeparate uuuu|glBlitFramebuffer iiiiiiiiuu|glBufferData ulpu|glBufferSubData ullp|glCheckFramebufferStatus u:u
glClear u|glClearBufferfi uifi|glClearBufferfv uip|glClearBufferiv uip|glClearBufferuiv uip|glClearColor ffff|glClearDepth d
glClearStencil i|glClientWaitSync puq:u|glColorMask bbbb|glCompileShader u|glCompressedTexImage2D uiuiiiip
glCompressedTexImage3D uiuiiiiip|glCompressedTexSubImage2D uiiiiiuip|glCompressedTexSubImage3D uiiiiiiiuip
glCopyBufferSubData uulll|glCopyTexImage2D uiuiiiii|glCopyTexSubImage2D uiiiiiii|glCopyTexSubImage3D uiiiiiiii
glCreateProgram :u|glCreateShader u:u|glCullFace u|glDeleteBuffers ip|glDeleteFramebuffers ip|glDeleteProgram u
glDeleteQueries ip|glDeleteRenderbuffers ip|glDeleteSamplers ip|glDeleteShader u|glDeleteSync p|glDeleteTextures ip
glDeleteTransformFeedbacks ip|glDeleteVertexArrays ip|glDepthFunc u|glDepthMask b|glDepthRange dd|glDetachShader uu|glDisable u
glDisableVertexAttribArray u|glDrawArrays uii|glDrawArraysInstanced uiii|glDrawBuffers ip|glDrawElements uiup
glDrawElementsInstanced uiupi|glDrawRangeElements uuuiup|glEnable u|glEnableVertexAttribArray u|glEndQuery u
glEndTransformFeedback |glFenceSync uu:p|glFinish |glFlush |glFramebufferRenderbuffer uuuu|glFramebufferTexture2D uuuui
glFramebufferTextureLayer uuuii|glFrontFace u|glGenBuffers ip|glGenFramebuffers ip|glGenQueries ip|glGenRenderbuffers ip
glGenSamplers ip|glGenTextures ip|glGenTransformFeedbacks ip|glGenVertexArrays ip|glGenerateMipmap u
glGetActiveAttrib uuipppp|glGetActiveUniform uuipppp|glGetActiveUniformBlockName uuipp|glGetActiveUniformBlockiv uuup
glGetActiveUniformsiv uipup|glGetAttachedShaders uipp|glGetAttribLocation up:i|glGetBooleanv up|glGetBufferParameteriv uup
glGetBufferSubData ullp|glGetError :u|glGetFloatv up|glGetFragDataLocation up:i|glGetFramebufferAttachmentParameteriv uuup
glGetInteger64v up|glGetIntegeri_v uup|glGetIntegerv up|glGetInternalformativ uuuip|glGetProgramInfoLog uipp|glGetProgramiv uup
glGetQueryObjectuiv uup|glGetQueryiv uup|glGetRenderbufferParameteriv uup|glGetSamplerParameterfv uup
glGetSamplerParameteriv uup|glGetShaderInfoLog uipp|glGetShaderPrecisionFormat uupp|glGetShaderiv uup|glGetString u:p
glGetSynciv puipp|glGetTexParameterfv uup|glGetTexParameteriv uup|glGetTransformFeedbackVarying uuipppp
glGetUniformBlockIndex up:u|glGetUniformIndices uipp|glGetUniformLocation up:i|glGetUniformfv uip|glGetUniformiv uip
glGetUniformuiv uip|glGetVertexAttribfv uup|glGetVertexAttribiv uup|glGetVertexAttribIiv uup|glGetVertexAttribIuiv uup
glGetVertexAttribPointerv uup|glHint uu|glIsBuffer u:b|glIsEnabled u:b|glIsFramebuffer u:b|glIsProgram u:b|glIsQuery u:b
glIsRenderbuffer u:b|glIsSampler u:b|glIsShader u:b|glIsSync p:b|glIsTexture u:b|glIsTransformFeedback u:b|glIsVertexArray u:b
glLineWidth f|glLinkProgram u|glPauseTransformFeedback |glPixelStorei ui|glPolygonOffset ff|glReadBuffer u
glReadPixels iiiiuup|glRenderbufferStorage uuii|glRenderbufferStorageMultisample uiuii|glResumeTransformFeedback
glSampleCoverage fb|glSamplerParameterf uuf|glSamplerParameteri uui|glScissor iiii|glShaderSource uipp|glStencilFunc uiu
glStencilFuncSeparate uuiu|glStencilMask u|glStencilMaskSeparate uu|glStencilOp uuu|glStencilOpSeparate uuuu
glTexImage2D uiiiiiuup|glTexImage3D uiiiiiiuup|glTexParameterf uuf|glTexParameteri uui|glTexStorage2D uiuii
glTexStorage3D uiuiii|glTexSubImage2D uiiiiiuup|glTexSubImage3D uiiiiiiiuup|glTransformFeedbackVaryings uipu
glUniform1f if|glUniform1fv iip|glUniform1i ii|glUniform1iv iip|glUniform1ui iu|glUniform1uiv iip|glUniform2f iff
glUniform2fv iip|glUniform2i iii|glUniform2iv iip|glUniform2ui iuu|glUniform2uiv iip|glUniform3f ifff|glUniform3fv iip
glUniform3i iiii|glUniform3iv iip|glUniform3ui iuuu|glUniform3uiv iip|glUniform4f iffff|glUniform4fv iip|glUniform4i iiiii
glUniform4iv iip|glUniform4ui iuuuu|glUniform4uiv iip|glUniformBlockBinding uuu|glUniformMatrix2fv iibp
glUniformMatrix2x3fv iibp|glUniformMatrix2x4fv iibp|glUniformMatrix3fv iibp|glUniformMatrix3x2fv iibp
glUniformMatrix3x4fv iibp|glUniformMatrix4fv iibp|glUniformMatrix4x2fv iibp|glUniformMatrix4x3fv iibp|glUseProgram u
glValidateProgram u|glVertexAttrib1f uf|glVertexAttrib1fv up|glVertexAttrib2f uff|glVertexAttrib2fv up|glVertexAttrib3f ufff
glVertexAttrib3fv up|glVertexAttrib4f uffff|glVertexAttrib4fv up|glVertexAttribDivisor uu|glVertexAttribI4i uiiii
glVertexAttribI4iv up|glVertexAttribI4ui uuuuu|glVertexAttribI4uiv up|glVertexAttribIPointer uiuip|glVertexAttribPointer uiubip
glViewport iiii|glWaitSync puq`;
const TYPES = { u: FFIType.u32, i: FFIType.i32, f: FFIType.f32, d: FFIType.f64, b: FFIType.u8, p: FFIType.ptr, l: FFIType.i64, q: FFIType.u64 } as const;

type Letter = keyof typeof TYPES;
type Args<S extends string> = S extends `${infer First extends Letter}${infer Tail}`
  ? [FFITypeToArgsType[(typeof TYPES)[First]], ...Args<Tail>]
  : [];
type Signature<S extends string> = S extends `${infer Parameters}:${infer Result extends Letter}`
  ? (...args: Args<Parameters>) => FFITypeToReturnsType[(typeof TYPES)[Result]]
  : (...args: Args<S>) => void;
type Split<S extends string, Separator extends string> = S extends `${infer First}${Separator}${infer Rest}`
  ? First | Split<Rest, Separator>
  : S;
type SymbolEntry = Split<Split<typeof SIGNATURES, "\n">, "|">;
type OpenGL = {
  [Entry in SymbolEntry as Entry extends `${infer Name} ${string}` ? Name : Exclude<Entry, "">]:
    Signature<Entry extends `${string} ${infer Shape}` ? Shape : "">;
};

let lib: OpenGL | undefined;
export function gl(): OpenGL {
  if (lib) return lib;
  const symbols: Record<string, FFIFunction> = {};
  for (const entry of SIGNATURES.trim().split(/[|\n]/)) {
    const [name, sig = ""] = entry.trim().split(" ");
    const [args, ret] = sig.split(":");
    symbols[name] = { args: [...(args ?? "")].map((c) => TYPES[c as Letter]), returns: ret ? TYPES[ret as Letter] : FFIType.void };
  }
  // The callable types and the dlopen descriptors both come from SIGNATURES.
  lib = dlopen("/System/Library/Frameworks/OpenGL.framework/OpenGL", symbols).symbols as unknown as OpenGL;
  return lib;
}

let current: Pointer | null = null;
export function use(ctx: { _cgl: Pointer }) {
  if (current === ctx._cgl) return;
  gl().CGLSetCurrentContext(ctx._cgl);
  current = ctx._cgl;
}

// A 3.2+ core profile context: macOS gives 4.1.
export function createCGL(): Pointer {
  const g = gl();
  const attrs = new Int32Array([99 /* OpenGLProfile */, 0x3200, 73 /* Accelerated */, 96 /* AllowOfflineRenderers */, 0]);
  const format = new BigUint64Array(1);
  const out = new BigUint64Array(1);
  if (g.CGLChoosePixelFormat(attrs, format, new Int32Array(1)) || !format[0]) throw new Error("gpuijs: no OpenGL pixel format for WebGL");
  const pixelFormat = Number(format[0]) as Pointer;
  const err = g.CGLCreateContext(pixelFormat, null, out);
  g.CGLDestroyPixelFormat(pixelFormat);
  if (err || !out[0]) throw new Error(`gpuijs: OpenGL context for WebGL failed (CGL error ${err})`);
  return Number(out[0]) as Pointer;
}

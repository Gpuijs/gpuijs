/** GLSL ES (1.00 or 3.00) as GLSL 4.10 core takes it. */
export function translateShader(source: string, vertex: boolean) {
  let src = String(source).replace(/^﻿/, "");
  const es3 = /^\s*#version\s+300\s+es\b/m.test(src);
  src = src.replace(/^[ \t]*#version[^\n]*/m, "");
  // Precision on opaque types is ES-only.
  src = src.replace(/^[ \t]*precision\s+\w+\s+[iu]?sampler\w*\s*;/gm, "");
  // What an ES compiler predefines; shaders test them (`#ifdef GL_ES` picks Pixi's WebGL1 branch).
  // GL may not `#define` GL_ names, so they're renamed.
  src = src.replace(/\b(GL_ES|GL_FRAGMENT_PRECISION_HIGH)\b/g, "gpuijs_$1");
  const version = `#version 410 core\n#define gpuijs_GL_ES 1\n${vertex ? "" : "#define gpuijs_GL_FRAGMENT_PRECISION_HIGH 1\n"}`;
  if (es3) return version + src.replace(/\bgl_FragColor\b/g, "gpuijs_FragColor");
  // 1.00's extensions are core GL 4.1.
  src = src.replace(/^[ \t]*#extension\s+GL_(OES_standard_derivatives|EXT_shader_texture_lod|EXT_frag_depth|EXT_draw_buffers)\b[^\n]*/gm, "");
  src = src.replace(/\bgl_FragDepthEXT\b/g, "gl_FragDepth");
  let head = version;
  head += vertex ? "#define attribute in\n#define varying out\n" : "#define varying in\n";
  for (const [from, to] of [["texture2DProjLodEXT", "textureProjLod"], ["texture2DLodEXT", "textureLod"], ["textureCubeLodEXT", "textureLod"], ["texture2DGradEXT", "textureGrad"], ["texture2DProjGradEXT", "textureProjGrad"], ["textureCubeGradEXT", "textureGrad"], ["texture2DProjLod", "textureProjLod"], ["texture2DProj", "textureProj"], ["texture2DLod", "textureLod"], ["texture2D", "texture"], ["textureCubeLod", "textureLod"], ["textureCube", "texture"]]) {
    head += `#define ${from} ${to}\n`;
  }
  if (!vertex) {
    const data = new Set([...src.matchAll(/\bgl_FragData\s*\[\s*(\d+)\s*\]/g)].map((m) => Number(m[1])));
    if (data.size) {
      src = src.replace(/\bgl_FragData\s*\[\s*(\d+)\s*\]/g, "gpuijs_FragData$1");
      for (const n of data) head += `layout(location = ${n}) out vec4 gpuijs_FragData${n};\n`;
    } else if (/\bgl_FragColor\b/.test(src)) {
      src = src.replace(/\bgl_FragColor\b/g, "gpuijs_FragColor");
      head += "out vec4 gpuijs_FragColor;\n";
    }
  }
  return head + src;
}

import type { Natives } from "./internals.ts";
import type { WebGLRenderingContextBase } from "./context.ts";

export class WebGLObject<Id = number> {
  declare readonly _ctx: WebGLRenderingContextBase;
  declare readonly _id: Id;
  declare _deleted?: boolean;

  constructor(ctx: WebGLRenderingContextBase, id: Id) {
    this._ctx = ctx;
    this._id = id;
  }
}
export class WebGLBuffer extends WebGLObject {}
export class WebGLFramebuffer extends WebGLObject {}
export class WebGLProgram extends WebGLObject {}
export class WebGLQuery extends WebGLObject {}
export class WebGLRenderbuffer extends WebGLObject {}
export class WebGLSampler extends WebGLObject {}
export class WebGLShader extends WebGLObject {
  declare _type?: number;
  declare _source?: string;
}
export class WebGLSync extends WebGLObject<ReturnType<Natives["glFenceSync"]>> {}
export class WebGLTexture extends WebGLObject {}
export class WebGLTransformFeedback extends WebGLObject {}
export class WebGLVertexArrayObject extends WebGLObject {}
export class WebGLUniformLocation {
  declare readonly _program: WebGLProgram;
  declare readonly _id: number;
  declare readonly _name: string;

  constructor(program: WebGLProgram, id: number, name: string) {
    Object.assign(this, { _program: program, _id: id, _name: name });
  }
}
export class WebGLActiveInfo {
  declare readonly name: string;
  declare readonly size: number;
  declare readonly type: number;

  constructor(name: string, size: number, type: number) {
    Object.assign(this, { name, size, type });
  }
}
export class WebGLShaderPrecisionFormat {
  declare readonly rangeMin: number;
  declare readonly rangeMax: number;
  declare readonly precision: number;

  constructor(rangeMin: number, rangeMax: number, precision: number) {
    Object.assign(this, { rangeMin, rangeMax, precision });
  }
}

export type Pixels = { width: number; height: number; rgba: Uint8Array };

export function readPixels(gl: WebGL2RenderingContext): Pixels {
  const { drawingBufferWidth: width, drawingBufferHeight: height } = gl;
  const rgba = new Uint8Array(width * height * 4);
  gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, rgba);
  const error = gl.getError();
  if (error !== gl.NO_ERROR) throw new Error(`WebGL readback failed, error 0x${error.toString(16)}`);
  return { width, height, rgba };
}

export function checkerColor(r: number, g: number, b: number): "warm" | "cool" | null {
  if (r > 100 && r > g * 1.5 && r > b * 1.5) return "warm";
  if (b > 100 && b > r * 1.5 && b > g * 1.4) return "cool";
  return null;
}

export function verifyTexture({ width, height, rgba }: Pixels, w: number, h: number) {
  if (width !== w || height !== h) throw new Error(`Unexpected buffer size ${width}×${height}; wanted ${w}×${h}`);
  let warm = 0;
  let cool = 0;
  let sumX = 0;
  for (let i = 0; i < rgba.length; i += 4) {
    const color = checkerColor(rgba[i], rgba[i + 1], rgba[i + 2]);
    if (!color) continue;
    if (color === "warm") warm++;
    else cool++;
    sumX += (i / 4) % width;
  }
  if (warm < 200 || cool < 200) throw new Error(`Missing textured pixels: warm=${warm}, cool=${cool}`);
  return { width, height, warm, cool, centerX: Math.round(sumX / (warm + cool)) };
}

export function verifyMotion(first: Pixels, second: Pixels) {
  const { width, height } = first;
  let changed = 0;
  for (let i = 0; i < first.rgba.length; i += 4) {
    if (first.rgba[i] !== second.rgba[i] || first.rgba[i + 1] !== second.rgba[i + 1] || first.rgba[i + 2] !== second.rgba[i + 2]) changed++;
  }
  const deltaX = verifyTexture(second, width, height).centerX - verifyTexture(first, width, height).centerX;
  if (changed < 1000 || deltaX < 15) throw new Error(`The glTF clip did not move the texture right: changed=${changed}, dx=${deltaX}`);
  return { changed, deltaX };
}

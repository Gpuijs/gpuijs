/** The immutable-looking list `input.files` exposes. It is an Array subclass so the methods
 * libraries use (`length`, indexing, iteration, `Array.from`) work without a host object. */
export class GPUiJSFileList extends Array<File> {
  item(index: number): File | null {
    return this[index] ?? null;
  }
}

export function fileList(files: readonly File[] = []) {
  return new GPUiJSFileList(...files);
}

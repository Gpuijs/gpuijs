import { statSync } from "node:fs";
import { fileList } from "./file-list.ts";

// Formats are ASCII-lowercased, with the spec's two legacy aliases (`text`, `url`).
const dtFormat = (type: unknown) => {
  const t = String(type).toLowerCase();
  return t === "text" ? "text/plain" : t === "url" ? "text/uri-list" : t;
};
const DROP_EFFECTS = ["none", "copy", "link", "move"] as const;
const EFFECTS_ALLOWED = ["none", "copy", "copyLink", "copyMove", "link", "linkMove", "move", "all", "uninitialized"] as const;

export type DropEffect = (typeof DROP_EFFECTS)[number];
type EffectAllowed = (typeof EFFECTS_ALLOWED)[number];
type Mode = "readwrite" | "readonly" | "protected";

function includes<T extends string>(values: readonly T[], value: string): value is T {
  return (values as readonly string[]).includes(value);
}

interface TransferItem {
  kind: "string" | "file";
  type: string;
  getAsString(callback?: (value: string) => void): void;
  getAsFile(): File | null;
}

export interface DroppedFile extends File {
  readonly path: string;
}

// A `File` for a path an OS file drag dropped (see dnd.ts): the host sends only
// paths, and the bytes stay on disk — JS runs in Bun with full fs access, so reads
// delegate lazily to `Bun.file(path)` instead of crossing the host socket. Metadata
// is a snapshot at drop time: `size`/`lastModified` from stat, `type` guessed from
// the extension (Bun's table, parameters stripped). The native `File` (where one
// exists) is constructed empty and its read methods/`size` shadowed to read from
// the path on demand; `path` is a gpuijs extension naming the source path.
export function osFileFromPath(path: string): DroppedFile {
  const source = String(path);
  const name = source.split(/[\\/]/).filter(Boolean).pop() ?? source;
  let stat = null;
  try {
    stat = statSync(source);
  } catch {}
  const bunFile = () => {
    try {
      return globalThis.Bun?.file?.(source) ?? null;
    } catch {
      return null;
    }
  };
  const initial = bunFile();
  const type = String(initial?.type ?? "").split(";")[0].trim();
  const lastModified = stat?.mtimeMs != null ? Math.round(stat.mtimeMs) : initial?.lastModified ?? 0;
  const size = stat?.isDirectory?.() ? 0 : stat?.size ?? initial?.size ?? 0;
  let file: File | Pick<File, "name" | "size" | "type" | "lastModified"> | null = null;
  if (typeof File === "function") {
    try {
      file = new File([], name, { type, lastModified });
    } catch {}
  }
  file ??= { name, size: 0, type, lastModified };
  const read = () => bunFile() ?? { text: async () => "", arrayBuffer: async () => new ArrayBuffer(0), stream: () => new ReadableStream<Uint8Array<ArrayBuffer>>(), slice: (_start?: number, _end?: number, _type?: string) => new Blob([]) };
  Object.defineProperties(file, {
    size: { value: size, enumerable: true },
    // Bun's File constructor re-adds parameters (`text/plain;charset=utf-8`); report the bare mime.
    type: { value: type, enumerable: true },
    path: { value: source, enumerable: true },
    text: { value: () => read().text() },
    arrayBuffer: { value: () => read().arrayBuffer() },
    stream: { value: () => read().stream() },
    slice: { value: (start?: number, end?: number, contentType?: string) => read().slice(start, end, contentType) },
  });
  if (!("bytes" in file) || typeof file.bytes !== "function") {
    Object.defineProperty(file, "bytes", { value: async () => new Uint8Array(await read().arrayBuffer()) });
  }
  return file as DroppedFile;
}

// The string items set with `setData()`, plus the files of an OS file drop
// (installed by `_setFiles`, below).
class DataTransferItemList extends Array<TransferItem> {
  declare readonly _transfer?: DataTransfer;

  add(data: unknown, type: string) {
    this._transfer?.setData(type, data);
  }
  remove(index: number) {
    const item = this[index];
    if (item) this._transfer?.clearData(item.type);
  }
  clear() {
    this._transfer?.clearData();
  }
}

// One DataTransfer serves clipboard events and (see dnd.ts) an HTML5 drag. Its mode follows the
// spec's drag modes: "readwrite" in `dragstart` (and for the clipboard events created here),
// "protected" while a drag moves (`getData` reads "" until the drop, `setData` is ignored), and
// "readonly" in `drop`, where the data finally reads. `dnd.ts` drives the mode per event with
// the `_dragMode`/`_setDropEffect` internals.
export class DataTransfer {
  #data = new Map<string, string>();
  #items = new DataTransferItemList();
  #mode: Mode = "readwrite";
  #dropEffect: DropEffect = "none";
  #effectAllowed: EffectAllowed = "all";
  #dropEffectTouched = false;
  files = fileList();
  constructor() {
    Object.defineProperty(this.#items, "_transfer", { value: this });
  }
  get types() {
    return [...this.#data.keys(), ...(this.files.length ? ["Files"] : [])];
  }
  get items() {
    return this.#items;
  }
  get dropEffect(): DropEffect {
    return this.#dropEffect;
  }
  set dropEffect(v: string) {
    const effect = String(v);
    if (!includes(DROP_EFFECTS, effect)) return;
    this.#dropEffect = effect;
    this.#dropEffectTouched = true;
  }
  get effectAllowed(): EffectAllowed {
    return this.#effectAllowed;
  }
  set effectAllowed(v: string) {
    const effect = String(v);
    // Writable only while the source fills the transfer (see `_dragMode`).
    if (this.#mode !== "readwrite" || !includes(EFFECTS_ALLOWED, effect)) return;
    this.#effectAllowed = effect;
  }
  getData(type: string) {
    if (this.#mode === "protected") return "";
    return this.#data.get(dtFormat(type)) ?? "";
  }
  setData(type: string, value: unknown) {
    if (this.#mode !== "readwrite") return;
    const format = dtFormat(type);
    this.#data.set(format, String(value));
    if (!this.#items.some((i) => i.type === format)) {
      const dt = this;
      this.#items.push({
        kind: "string",
        type: format,
        getAsString(callback) {
          callback?.(dt.getData(format));
        },
        getAsFile() {
          return null;
        },
      });
    }
  }
  // No drag preview is rendered in v1 (see docs/pages/events.md); accepted and ignored,
  // as SortableJS calls this in `dragstart` when it sets its drag image.
  setDragImage(..._args: [image: Element, x: number, y: number]) {}
  clearData(type?: string) {
    if (this.#mode !== "readwrite") return;
    if (type) {
      const format = dtFormat(type);
      this.#data.delete(format);
      const at = this.#items.findIndex((i) => i.type === format);
      if (at >= 0) this.#items.splice(at, 1);
      if (format === "files") {
        this.files = fileList();
        for (let i = this.#items.length - 1; i >= 0; i--) if (this.#items[i].kind === "file") this.#items.splice(i, 1);
      }
    } else {
      this.#data.clear();
      this.#items.length = 0;
      this.files = fileList();
    }
  }
  // Internals for the drag session (dnd.ts), not the spec surface.
  // Installs an OS file drop's files (and their `kind: "file"` items). Files
  // read in every mode: unlike string data they are not protected mid-drag.
  _setFiles(files: File[]) {
    this.files = fileList(files);
    for (let i = this.#items.length - 1; i >= 0; i--) if (this.#items[i].kind === "file") this.#items.splice(i, 1);
    for (const file of files) {
      this.#items.push({
        kind: "file",
        type: file.type || "application/octet-stream",
        getAsFile() {
          return file;
        },
        getAsString(callback) {
          callback?.("");
        },
      });
    }
  }
  _dragMode(mode: Mode) {
    this.#mode = mode;
  }
  _beginDropEffect() {
    this.#dropEffectTouched = false;
  }
  get _dropEffectTouched() {
    return this.#dropEffectTouched;
  }
  _setDropEffect(v: string) {
    this.#dropEffect = includes(DROP_EFFECTS, v) ? v : "none";
  }
}

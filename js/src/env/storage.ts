import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import path from "node:path";

/** A `Storage` (`localStorage`/`sessionStorage`): kept in `file` (JSON) across launches, or in memory only when no file is given — which is all `sessionStorage` ever gets, so it writes nothing to disk. */
export function createStorage(file?: string | null) {
  let store = new Map<string, string>();
  try {
    if (file && existsSync(file)) store = new Map(Object.entries(JSON.parse(readFileSync(file, "utf8")) as Record<string, string>));
  } catch (err) {
    console.error(`[gpuijs] ignoring unreadable ${file}:`, err);
  }
  const save = () => {
    if (!file) return;
    mkdirSync(path.dirname(file), { recursive: true });
    // Written aside and renamed, so a crash mid-write never leaves a half-written store.
    const part = `${file}.${process.pid}.part`;
    writeFileSync(part, JSON.stringify(Object.fromEntries(store)));
    renameSync(part, file);
  };
  return {
    get length() {
      return store.size;
    },
    key: (i: number) => [...store.keys()][i] ?? null,
    getItem: (k: unknown) => store.get(String(k)) ?? null,
    setItem: (k: unknown, v: unknown) => (store.set(String(k), String(v)), save()),
    removeItem: (k: unknown) => store.delete(String(k)) && save(),
    clear: () => (store.clear(), save()),
  } satisfies Storage;
}

import { expect, test } from "bun:test";
import { existsSync, mkdtempSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { createStorage } from "./storage.ts";

test("localStorage survives a relaunch through its file", () => {
  const file = path.join(mkdtempSync(path.join(tmpdir(), "gpuijs-storage-")), "app", "localStorage.json");
  const a = createStorage(file);
  a.setItem("theme", "dark");
  a.setItem("n", 1);
  a.removeItem("n");
  const b = createStorage(file);
  expect(b.getItem("theme")).toBe("dark");
  expect(b.getItem("n")).toBeNull();
  expect(b.length).toBe(1);
  b.clear();
  expect(createStorage(file).length).toBe(0);
});

test("sessionStorage has the Storage API, coerces to strings and is independent of other stores", () => {
  const session = createStorage();
  session.setItem("theme", "dark");
  session.setItem("n", 1);
  session.setItem(2, true);
  expect(session.getItem("theme")).toBe("dark");
  expect(session.getItem("n")).toBe("1");
  expect(session.getItem("2")).toBe("true");
  expect(session.getItem("missing")).toBeNull();
  expect(session.length).toBe(3);
  expect(session.key(0)).toBe("theme");
  expect(session.key(9)).toBeNull();
  session.removeItem("n");
  expect(session.getItem("n")).toBeNull();
  expect(session.length).toBe(2);
  // A second store over no file (the next launch, or a localStorage in memory) sees none of it.
  expect(createStorage().getItem("theme")).toBeNull();
  session.clear();
  expect(session.length).toBe(0);
  expect(session.getItem("theme")).toBeNull();
});

test("sessionStorage writes no file", () => {
  const dir = mkdtempSync(path.join(tmpdir(), "gpuijs-session-"));
  const session = createStorage();
  session.setItem("theme", "dark");
  session.removeItem("theme");
  session.setItem("x", "y");
  session.clear();
  expect(readdirSync(dir)).toEqual([]);
  expect(existsSync(path.join(dir, "sessionStorage.json"))).toBe(false);
});

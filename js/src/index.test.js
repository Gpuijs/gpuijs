import { expect, test } from "bun:test";
import { body, withWindow } from "./index.js";

test("the document window scope follows async framework work", async () => {
  const first = body();
  const second = withWindow({ id: 2 }, () =>
    new Promise((resolve) => setTimeout(() => resolve(body()), 0)),
  );

  expect(await second).not.toBe(first);
  expect(await second).toBe(withWindow({ id: 2 }, () => body()));
  expect(body()).toBe(first);
});

import { expect, test } from "bun:test";
import { body, head, withWindow } from "./index.js";

test("the document window scope follows async framework work", async () => {
  const first = body();
  const second = withWindow({ id: 2 }, () =>
    new Promise((resolve) => setTimeout(() => resolve([body(), head()]), 0)),
  );

  expect((await second)[0]).not.toBe(first);
  expect((await second)[0]).toBe(withWindow({ id: 2 }, () => body()));
  expect((await second)[1]).toBe(withWindow({ id: 2 }, () => head()));
  expect((await second)[1]).not.toBe(head());
  expect(body()).toBe(first);
});

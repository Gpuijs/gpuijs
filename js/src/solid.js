// `@gpuijs/core/solid`: a Solid app in the window. Import it first, before anything that loads Solid.
import "./env.js";
import { render as mount } from "solid-js/web";
import { Window, bodyForWindow, withWindow } from "./index.js";
export * from "./index.js";

/** Renders `() => <App />` into the window; returns a function that unmounts it. */
export function render(code, win) {
  const target = win ?? Window.getAllWindows()[0] ?? new Window();
  return withWindow(target, () => mount(code, bodyForWindow(target)));
}

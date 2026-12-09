// `@gpuijs/core/vue`: a Vue app in the window. Import it before anything that loads Vue, which reads
// `document` once, as it loads.
import "./env.js";
import { createApp } from "vue";
import { Window, bodyForWindow, withWindow } from "./index.js";
export * from "./index.js";

/** Mounts a component, or an app from `createApp` with its plugins installed, into the window. */
export function render(app, props, win) {
  if (props instanceof Window) {
    win = props;
    props = undefined;
  }
  const vue = typeof app.mount === "function" ? app : createApp(app, props);
  const target = win ?? Window.getAllWindows()[0] ?? new Window();
  withWindow(target, () => vue.mount(bodyForWindow(target)));
  return vue;
}

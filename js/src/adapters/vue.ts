// `@gpuijs/core/vue`: a Vue app in the window. Import it before anything that loads Vue, which reads
// `document` once, as it loads.
import "../env/env.ts";
import type { App, Component } from "vue";
import { Window, bodyForWindow, withWindow } from "./index.ts";
export * from "./index.ts";

// Vue's runtime captures `document` as soon as it loads. A static import can load its CJS build
// before env.ts in Bun's ESM/CJS interop, so load it only after the environment is installed.
const { createApp } = await import("vue");

function isApp(value: App | Component): value is App {
  return "mount" in value && typeof value.mount === "function";
}

type RootProps = Record<string, unknown>;

/** Mounts a component, or an app from `createApp` with its plugins installed, into the window. */
export function render(app: App | Component, win?: Window): App;
export function render(app: App | Component, props: RootProps | null | undefined, win?: Window): App;
export function render(app: App | Component, props?: RootProps | Window | null, win?: Window): App {
  let rootProps: RootProps | null | undefined;
  if (props instanceof Window) win = props;
  else rootProps = props;
  const vue = isApp(app) ? app : createApp(app, rootProps);
  const target = win ?? Window.getAllWindows()[0] ?? new Window();
  withWindow(target, () => vue.mount(bodyForWindow(target)));
  return vue;
}

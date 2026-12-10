// Single-file runtime embedded in the native host for cargo-installed Linux builds.
// env.ts must initialize browser globals before applications import the window API.
import "./src/env/env.ts";
export * from "./src/adapters/index.ts";

// Single-file runtime embedded in the native host for cargo-installed Linux builds.
// env.js must initialize browser globals before applications import the window API.
import "./src/env.js";
export * from "./src/index.js";

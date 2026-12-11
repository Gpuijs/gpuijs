# Native Three.js and PixiJS 3D compatibility probe

Run from the GPUiJS checkout with Bun and a built native host:

```sh
GPUIJS_HOST="$PWD/target/debug/gpuijs" bun examples/webgl-demo/pixi-3d-smoke/tools/run.ts
```

The runner installs pinned example-only dependencies in a temporary directory.
On Linux, it needs a running Wayland or X11 session. For a software/headless
Wayland run, start a headless compositor such as Weston and set
`LIBGL_ALWAYS_SOFTWARE=1`. On macOS it checks GL readbacks only because the
GPUI framebuffer capture is Linux-only. `--readback-only` uses that mode
explicitly on Linux too. To save the Linux native frame, set
`GPUIJS_3D_SCREENSHOT=/absolute/path/to/3d.png`.

The probe exercises Three.js 0.170.0's `GLTFLoader.loadAsync` and official
`@pixi/3d@0.1.0` with `pixi.js@8.23.0`'s `Assets.load`. Both load the same
local glTF 2.0 fixture with external uncompressed BIN data and a PNG UV
checker, check that the actual WebGL2 pixels move when applying an authored
animation, and verify that the texture still draws after resize. On Linux,
two independently cropped regions of the native screenshot must match the
positions of the WebGL readbacks; a blank canvas or the wrong window cannot
pass. The fixture uses project-authored geometry and colors, no downloaded
model or runtime network asset.

Set `PIXI_PREFERENCE=default` to test automatic selection or
`PIXI_PREFERENCE=webgpu` to check [Pixi's fallback](https://pixijs.com/3d/guides/concepts/webgl-and-webgpu).
The probe requires actual WebGL2 for both engines. It does not claim native
WebGPU, compressed glTF, all PBR/shader extensions, or complete browser parity.

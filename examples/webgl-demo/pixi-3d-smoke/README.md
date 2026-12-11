# Official PixiJS 3D in GPUiJS

A standalone integration probe for `@pixi/3d@0.1.0` and `pixi.js@8.23.0`.
It is not part of the GPUiJS workspace install and does not change the core dependencies.
Copy this small probe into an independent directory (outside the repository's Bun workspace)
before installing its pinned dependencies.

From the root of a GPUiJS checkout with a built native host:

```sh
GPU_REPO="$PWD"
PROBE="$(mktemp -d)"
cp -r examples/webgl-demo/pixi-3d-smoke/{src,package.json,bun.lock} "$PROBE/"
cd "$PROBE"
bun install --frozen-lockfile
mkdir -p node_modules/@gpuijs
ln -s "$GPU_REPO/js" node_modules/@gpuijs/core
GPUIJS_HOST="$GPU_REPO/target/debug/gpuijs" bun "$GPU_REPO/js/bin/gpuijs.js" dev .
```

The probe requires WebGL2, draws a lit cube and a green 2D Pixi marker, then
checks that actual framebuffer pixels change after rotating the mesh. Set
`PIXI_ANIMATE=1` for continuous motion, or `PIXI_PREFERENCE=default` to test
automatic renderer selection. The optional `PIXI_PREFERENCE=webgpu` still
selects WebGL2 here: GPUiJS does not currently expose native WebGPU.

This is the current official [PixiJS 3D renderer](https://pixijs.com/3d/guides/concepts/webgl-and-webgpu),
not the legacy `pixi3d/pixi7` package.

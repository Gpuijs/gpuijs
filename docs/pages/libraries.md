# Library compatibility

gpuijs runs libraries unchanged when they stick to their framework and the DOM subset that [host nodes](api.html#host-nodes) and the [browser environment](environment.html) provide. Each library below has been run in gpuijs: in an example app, in the test suite, or while building compatibility shims for it. gpuijs carries specific fixes for most of them.

Most of them are React libraries, because the large examples are React apps. Framework-agnostic ones (floating-ui, ApexCharts, Chart.js, flatpickr, axios) rely only on host nodes and the browser environment, which Vue and Solid apps get too. So far they have been tested from React apps. See [Frameworks](frameworks.html).

Import your framework's entry point (`@gpuijs/core/react`, `@gpuijs/core/vue` or `@gpuijs/core/solid`) first when you use any of these.

## Component libraries

| Library | Status | Notes |
| --- | --- | --- |
| **shadcn/ui** | Works | Used by `shadcn-demo` and `next-shadcn-dashboard`. Theme variables, `tw-animate-css` enter and exit animations, `ChartStyle`. |
| **Radix UI** | Works | Dialog, Popover, Select, Tooltip, Avatar and the other primitives shadcn/ui builds on. Focus scope, dismissal on outside presses, collision-aware positioning and hidden native inputs are all handled. |
| **Base UI** | Works | Used by `next-shadcn-dashboard`. Exit animations end at once, because `getAnimations()` returns `[]`. |
| **Material UI** (`@mui/material`) | Works | The `mui-dashboard` example runs MUI's dashboard template unmodified: Emotion styles, menus, selects, collapses, color schemes. |
| **MUI X Charts** | Works | Line, bar and pie charts, axis label measuring, tooltips, highlight on hover |
| **MUI X Data Grid** | Works | In `mui-dashboard` |
| **MUI X Date Pickers** | Works | In `mui-dashboard` |
| **MUI X Tree View** | Works | In `mui-dashboard` |
| **cmdk** | Works | Arrow and Enter key navigation from the input, attribute selectors on `cmdk-*` |
| **vaul** | Works | Drawer drags read their offset through `getComputedStyle().transform` |
| **sonner** | Works | Injected styles, stacked toasts |

## Charts and visualization

| Library | Status | Notes |
| --- | --- | --- |
| **Recharts** | Works | Text measured through [`measureText`](api.html#measuretext)-backed hidden spans, tooltips that follow the pointer |
| **ApexCharts** / react-apexcharts | Works | Builds its SVG with `createElementNS`. Label sizing through `getBBox()`, injected default styles, `innerHTML` tooltips. |
| **jsVectorMap** | Works | Region hover through SVG hit-testing, CSS `:hover` fills, page-coordinate tooltips |
| **MUI X Charts** | Works | See above |
| **Three.js** | Works | WebGL 2, textures from `TextureLoader`. See [Elements: canvas](elements.html#canvas). |
| **PixiJS** v8 | Works | WebGL renderer, `Graphics`, `Text`, `Ticker` |
| **PixiJS 3D** (`@pixi/3d` 0.1.0, PixiJS 8.23) | Linux smoke tested | Lit rotating cube and 2D HUD via WebGL2; see `examples/webgl-demo/pixi-3d-smoke`. No native WebGPU. |
| **Pixi3D** legacy (2.5, PixiJS 7.4) | Linux smoke tested | Lit cube with `pixi3d/pixi7`; create the GPUiJS window before importing PixiJS 7. |

## Positioning and overlays

| Library | Status | Notes |
| --- | --- | --- |
| **floating-ui** | Works | Host nodes pass its element checks. Geometry reads force a layout when needed. |
| **Popper.js** | Works | Fixed-position tooltips are placed against the window |
| **react-remove-scroll** | Works | Its injected styles apply |
| **react-resizable-panels** | Works | Use its browser build, which the CLI picks by default. Its drag cursor style is injected at runtime. |

## Routing, data and forms

| Library | Status | Notes |
| --- | --- | --- |
| **react-router** | Works | On the in-memory `history`. `ROUTE=/path` opens a route directly. |
| **TanStack Query** | Works | In `next-shadcn-dashboard` |
| **TanStack Table** | Works | In `next-shadcn-dashboard` |
| **TanStack Form** | Works | In `next-shadcn-dashboard` |
| **zod** | Works | `instanceof FileList` checks resolve |
| **axios** | Works | Through its `fetch` adapter |
| **react-helmet-async** | Partly | Renders. Setting `<html>`/`<body>` attributes through it does nothing. |

## Interaction and animation

| Library | Status | Notes |
| --- | --- | --- |
| **dnd-kit** | Works | Pointer-event sensors. Used by `next-shadcn-dashboard`. |
| **Lexical** | Works | Rich text through `beforeinput`. See [Elements: editable content](elements.html#editable-content). |
| **TipTap** / ProseMirror | Works | StarterKit; reads typing through `MutationObserver` |
| **embla-carousel** | Works | Used by `next-shadcn-dashboard` |
| **react-spring** | Works | Per-frame style writes through `el.style` |
| **tw-animate-css** | Works | Keyframes read each element's own `--tw-enter-*` variables |

## Calendars and pickers

| Library | Status | Notes |
| --- | --- | --- |
| **flatpickr** | Works | Builds its calendar with `createElement`, wraps its input, writes `input.value` |
| **FullCalendar** | Works | Event targets through `composedPath()` |
| **MUI X Date Pickers** | Works | See above |

## CSS-in-JS

| Library | Status | Notes |
| --- | --- | --- |
| **Emotion** | Works | MUI's styling engine, and `@emotion/styled` directly |
| **goober** | Works | Finds its sheet again through the element id global |
| **Tailwind CSS v4** | Built in | See [Styling](styling.html#tailwind-css) |

Libraries not listed here may well work. Try them, and watch the terminal for errors and `unsupported css` warnings.

## What tends not to work

Libraries that need these don't work yet:

- **Exact `IntersectionObserver` edge cases**: the observer supports window and element roots with ancestor clipping, `rootMargin` and thresholds (see [Browser environment](environment.html#what-isn-t-there)); only unlaid-out clipping ancestors are approximated.
- **Browser form internals**: native date/color picker popups and exact platform control behavior; `form.elements` and constraint validation themselves exist.
- **Interactive iframes and nested documents**. [Optional iframe providers](elements.html#iframes-with-an-optional-provider) can display previews.

## Making a library work

When a library fails, the error usually names the missing global or method. Most fixes are small additions to `js/src/env/env.ts` (globals) or the `HostNode` object in `js/src/dom/renderer.ts` (element methods). The existing shims show the pattern: each says which library needs it and why. See [Contributing](contributing.html).

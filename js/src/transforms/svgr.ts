// `import { ReactComponent } from "./x.svg?react"`, as vite-plugin-svgr compiles it with svgr's
// `icon: true`: a component drawing the file's markup at 1em, its props spread on the root <svg>.

import { parseMarkup, type MarkupElement, type MarkupNode } from "../dom/markup.ts";

const camel = (s: string) => s.trim().replace(/-([a-z])/g, (_, c) => c.toUpperCase());

/** SVG markup -> its root element as `[tag, props, children]`, props spelled as React takes them. */
type SvgProps = Record<string, string | Record<string, string>>;
type SvgElement = [tag: string, props: SvgProps, children: (string | SvgElement)[]];

function reactNode(node: MarkupElement): SvgElement;
function reactNode(node: MarkupNode): string | SvgElement;
function reactNode(node: MarkupNode): string | SvgElement {
  if (typeof node === "string") return node;
  const [tag, attrs, kids] = node;
  const props: SvgProps = {};
  for (const [name, value] of Object.entries(attrs)) {
    if (name === "class") props.className = value;
    else if (name === "style") {
      props.style = Object.fromEntries(value.split(";").filter((d) => d.includes(":")).map((d) => d.split(":").map(camel)));
    } else props[name] = value;
  }
  return [tag, props, kids.map(reactNode)];
}

export function parseSvg(markup: string): SvgElement {
  const root = parseMarkup(markup).find((node) => typeof node !== "string");
  if (root === undefined) throw new TypeError("gpuijs: SVG markup has no root element");
  return reactNode(root);
}

/** The JS module for one `.svg?react` import; `react` is the path the app resolves "react" to. */
export function svgModule(markup: string, react: string) {
  const [tag, props, kids] = parseSvg(markup);
  const tree = [tag, { ...props, width: "1em", height: "1em" }, kids];
  return `import { createElement as h } from ${JSON.stringify(react)};
const draw = ([t, a, k], props) => h(t, props ? { ...a, ...props } : a, ...k.map((c) => (typeof c === "string" ? c : draw(c))));
const tree = ${JSON.stringify(tree)};
export const ReactComponent = (props) => draw(tree, props);
`;
}

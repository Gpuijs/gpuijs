import { styleToCss } from "./style.ts";
import { className } from "./wire-props.ts";
import type { Props } from "./props.ts";

interface StyledNode {
  props: Props;
  classEdits?: Map<string, boolean>;
  styleWrites?: Record<PropertyKey, string>;
  imperative?: boolean;
  setAttribute(name: string, value: string): void;
}

// `el.classList.add("vaul-dragging")`: imperative class edits apply over React's `className`
// until React sets a new one, as in a browser.
export function writableClassList(n: StyledNode, later: () => void) {
  const edits = (n.classEdits = new Map<string, boolean>()); // class -> added (true) or removed (false)
  const has = (c: string) => edits.get(c) ?? String(n.props?.className ?? "").split(/\s+/).includes(c);
  const edit = (c: string, on: boolean) => {
    if (has(c) === on) return;
    // A library's own node has no React className to edit over: the class attribute is it.
    if (n.imperative) {
      const list = String(n.props.className ?? "").split(/\s+/).filter(Boolean);
      return n.setAttribute("class", (on ? [...list, c] : list.filter((x) => x !== c)).join(" "));
    }
    edits.set(c, on);
    later();
  };
  const list = () => className(n).split(/\s+/).filter(Boolean);
  return {
    add: (...cs: string[]) => cs.forEach((c) => edit(c, true)),
    remove: (...cs: string[]) => cs.forEach((c) => edit(c, false)),
    toggle: (c: string, force?: boolean) => (edit(c, force ?? !has(c)), has(c)),
    replace: (a: string, b: string) => has(a) && (edit(a, false), edit(b, true), true),
    contains: has,
    get length() {
      return list().length;
    },
    item: (i: number) => list()[i] ?? null,
    forEach: (callback: (value: string, index: number) => void) => list().forEach(callback),
    *[Symbol.iterator]() {
      yield* list();
    },
  };
}
// `el.style.left = "10px"`: imperative writes style the element over React's `style` prop, as in
// a browser (Radix Select positions its list this way). They reach the host with the next flush.
export function writableStyle(n: StyledNode, later: () => void) {
  const values: Record<PropertyKey, string> = (n.styleWrites = {});
  const camel = (name: string) => (name.startsWith("--") ? name : name.replace(/-([a-z])/g, (_, c) => c.toUpperCase()));
  // Emptying a property React also sets clears React's value too, as in the DOM, where both are
  // the one inline style (Popper.js empties `left` when it places a tooltip by `right`).
  const write = (key: PropertyKey, value: unknown, masks = true) => {
    const next = value != null && value !== ""
      ? String(value)
      : masks && (n.props.style as Record<PropertyKey, unknown> | undefined)?.[key] != null
        ? ""
        : undefined;
    if (values[key] === next) return;
    if (next === undefined) delete values[key];
    else values[key] = next;
    later();
  };
  const methods = {
    setProperty: (name: string, value: unknown) => write(camel(name), value),
    removeProperty: (name: string) => write(camel(name), null),
    getPropertyValue: (name: string) => values[camel(name)] ?? "",
  };
  // `cssText` is all of it: vaul saves it and assigns it back to undo its writes.
  const setCssText = (text: unknown) => {
    for (const key of Object.keys(values)) write(key, null, false);
    for (const decl of String(text ?? "").split(";")) {
      const at = decl.indexOf(":");
      if (at > 0) write(camel(decl.slice(0, at).trim()), decl.slice(at + 1).trim());
    }
  };
  // `style["font-size"]` is `style.fontSize`, as in the DOM (MUI X Charts styles the text it
  // measures so).
  const prop = (key: PropertyKey) => (typeof key === "string" ? camel(key) : key);
  return new Proxy(values, {
    get: (target, key) => (key === "cssText" ? styleToCss(target) : ((methods as Record<PropertyKey, unknown>)[key] ?? target[prop(key)] ?? "")),
    set: (_, key, value) => (key === "cssText" ? setCssText(value) : write(prop(key), value), true),
  }) as unknown as Record<string, unknown> & { cssText: unknown } & typeof methods;
}

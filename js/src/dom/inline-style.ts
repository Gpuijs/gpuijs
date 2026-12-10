import { styleToCss } from "./style.ts";
import { indexedList } from "./indexed-list.ts";
import type { Props } from "./props.ts";

interface StyledNode {
  props: Props;
  styleWrites?: Record<PropertyKey, string>;
}

const TOKEN_SPACE = /[\t\n\f\r ]/;

function checkedToken(value: string): string {
  const token = String(value);
  if (!token) throw new DOMException("A class token cannot be empty", "SyntaxError");
  if (TOKEN_SPACE.test(token)) throw new DOMException("A class token cannot contain whitespace", "InvalidCharacterError");
  return token;
}

const classLists = new WeakSet<object>();
export class DOMTokenListConstructor {
  constructor() { throw new TypeError("Illegal constructor"); }

  static [Symbol.hasInstance](value: unknown) {
    return value != null && typeof value === "object" && classLists.has(value);
  }
}

interface ClassAttributes {
  getAttribute(name: string): string | null;
  setAttribute(name: string, value: string): void;
}

// Class mutations use the same attribute path as className and setAttribute. React keeps a
// scripted write until it changes the className prop, and selectors see it immediately.
export function writableClassList(node: ClassAttributes): DOMTokenList {
  const value = () => node.getAttribute("class") ?? "";
  const tokens = () => [...new Set(value().split(/[\t\n\f\r ]+/).filter(Boolean))];
  const write = (tokens: string[]) => {
    if (tokens.length || node.getAttribute("class") !== null) node.setAttribute("class", tokens.join(" "));
  };
  const list = indexedList((index) => tokens()[index], () => tokens().length) as DOMTokenList;
  const methods = {
    get value() { return value(); },
    set value(text: string) { node.setAttribute("class", String(text)); },
    toString: value,
    add(...added: string[]) {
      write([...new Set([...tokens(), ...added.map(checkedToken)])]);
    },
    remove(...removed: string[]) {
      const drop = new Set(removed.map(checkedToken));
      write(tokens().filter((token) => !drop.has(token)));
    },
    toggle(raw: string, force?: boolean) {
      const token = checkedToken(raw);
      const current = tokens();
      const i = current.indexOf(token);
      const wanted = force === undefined ? i < 0 : Boolean(force);
      if (wanted && i < 0) write([...current, token]);
      if (!wanted && i >= 0) {
        current.splice(i, 1);
        write(current);
      }
      return wanted;
    },
    replace(raw: string, replacement: string) {
      const from = checkedToken(raw);
      const to = checkedToken(replacement);
      const current = tokens();
      const index = current.indexOf(from);
      if (index < 0) return false;
      current[index] = to;
      write([...new Set(current)]);
      return true;
    },
    contains: (token: string) => tokens().includes(String(token)),
    supports() { throw new TypeError("The class attribute has no supported token set"); },
    keys: () => tokens().keys(),
    values: () => tokens().values(),
    entries: () => tokens().entries(),
    forEach(callback: (value: string, index: number, list: DOMTokenList) => void, thisArg?: unknown) {
      tokens().forEach((value, index) => callback.call(thisArg, value, index, list));
    },
  };
  Object.defineProperties(list, Object.getOwnPropertyDescriptors(methods));
  classLists.add(list);
  return list;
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

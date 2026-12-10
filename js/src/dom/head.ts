// `document.head` for libraries that inject <style> elements (react-resizable-panels' drag cursor,
// sonner, react-remove-scroll): their CSS reaches the host, after the app's.
import type { AppFrame } from "../protocol/messages.ts";

type StylesFrame = Extract<AppFrame, { t: "styles" }>;

interface HeadElement {
  readonly nodeType: number;
  readonly tagName: "HEAD";
  readonly nodeName: "HEAD";
  readonly children: StyleElement[];
  appendChild<T>(element: T): T;
  insertBefore<T>(element: T): T;
  prepend(element: unknown): void;
  contains(element: unknown): boolean;
  removeChild<T>(element: T): T;
}

interface StyleElement {
  nodeType: number;
  tagName: "STYLE";
  nodeName: "STYLE";
  parentNode: HeadElement | null;
  text: string;
  rules: string[];
  textContent: unknown;
  innerHTML: unknown;
  firstChild: { data: unknown };
  id: string;
  _id?: string;
  readonly sheet: StyleSheet | null;
  appendChild<T extends TextSource | null | undefined>(node: T): T;
  remove(): void;
  setAttribute(name: string, value: unknown): void;
  removeAttribute(name: string): void;
  getAttribute(name: string): null;
}

interface TextSource {
  data?: string;
  textContent?: string | null;
}

interface StyleSheet {
  readonly cssRules: { cssText: string }[];
  insertRule(rule: string, index?: number): number;
  deleteRule(index: number): void;
  removeRule(index?: number): void;
}

function isStyle(element: unknown): element is StyleElement {
  return (element as { tagName?: string } | null | undefined)?.tagName === "STYLE";
}

const noop = () => {};
const notifications = new WeakMap<HeadElement, () => void>();
const notify = (style: StyleElement) => {
  if (style.parentNode) notifications.get(style.parentNode)?.();
};

export function createHead(send: (frame: StylesFrame) => void, rewrite = (css: string) => css) {
  let styles = new Set<StyleElement>();
  let queued = false;
  // Edits within one task (insert a rule, remove the old one) reach the host as one update, or
  // sooner when a forced layout needs them (MUI measures a menu as it opens, in its first CSS).
  const flush = () => {
    if (!queued) return;
    queued = false;
    send({ t: "styles", sheets: [...styles].map((s) => rewrite([s.text, ...s.rules].join("\n"))) });
  };
  const changed = () => {
    if (queued) return;
    queued = true;
    queueMicrotask(flush);
  };

  const head: HeadElement = {
    nodeType: 1,
    tagName: "HEAD",
    nodeName: "HEAD",
    appendChild(el) {
      if (isStyle(el)) {
        el.parentNode?.removeChild(el);
        styles.delete(el); // re-appending moves it last
        styles.add(el);
        el.parentNode = head;
        changed();
      }
      return el;
    },
    insertBefore(el) {
      return head.appendChild(el);
    },
    // Earlier sheets lose ties: ApexCharts puts its defaults first so the app's CSS wins.
    prepend(el) {
      if (isStyle(el)) {
        el.parentNode?.removeChild(el);
        styles = new Set([el, ...[...styles].filter((s) => s !== el)]);
        el.parentNode = head;
        changed();
      }
    },
    get children() {
      return [...styles];
    },
    contains(el) {
      return el === head || styles.has(el as StyleElement);
    },
    removeChild(el) {
      const style = el as StyleElement;
      if (styles.delete(style)) {
        style.parentNode = null;
        changed();
      }
      return el;
    },
  };

  // shortcut: rules added with insertRule follow the element's text whatever their index; fine for
  // libraries that keep a single rule (react-resizable-panels) or only use text.
  function createStyle(): StyleElement {
    const style: StyleElement = {
      nodeType: 1,
      tagName: "STYLE",
      nodeName: "STYLE",
      parentNode: null,
      text: "",
      rules: [],
      get textContent() {
        return style.text;
      },
      set textContent(value) {
        style.text = String(value ?? "");
        notify(style);
      },
      get innerHTML() {
        return style.text;
      },
      set innerHTML(value) {
        style.textContent = value;
      },
      appendChild(node) {
        style.textContent = style.text + (node?.data ?? node?.textContent ?? "");
        return node;
      },
      // goober writes its CSS through the element's text node.
      firstChild: {
        get data() {
          return style.text;
        },
        set data(value) {
          style.textContent = value;
        },
      },
      // goober finds its sheet again as `window._goober`, the global a browser makes for an element id.
      get id() {
        return style._id ?? "";
      },
      set id(value) {
        style._id = value;
        if (value) (globalThis as Record<string, unknown>)[value] ??= style;
      },
      remove() {
        style.parentNode?.removeChild(style);
      },
      setAttribute: noop,
      removeAttribute: noop,
      getAttribute: () => null,
      // As in the DOM, a style element has a sheet only while it is in the document.
      get sheet() {
        return style.parentNode ? sheet : null;
      },
    };
    const sheet: StyleSheet = {
      get cssRules() {
        return style.rules.map((cssText) => ({ cssText }));
      },
      insertRule(rule, index = 0) {
        style.rules.splice(index, 0, rule);
        notify(style);
        return index;
      },
      deleteRule(index) {
        style.rules.splice(index, 1);
        notify(style);
      },
      removeRule(index = 0) {
        sheet.deleteRule(index);
      },
    };
    return style;
  }

  // `resend` forces the current sheets out again without an edit: the font resolver uses it
  // when a remote or woff2 font finishes resolving, since rewriting happens in `flush`.
  const resend = () => {
    if (!styles.size) return;
    send({ t: "styles", sheets: [...styles].map((s) => rewrite([s.text, ...s.rules].join("\n"))) });
  };
  notifications.set(head, changed);
  return { head, createStyle, flush, resend };
}

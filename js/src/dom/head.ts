// `document.head` for libraries that inject <style> elements (react-resizable-panels' drag cursor,
// sonner, react-remove-scroll): their CSS reaches the host, after the app's.
import type { AppFrame } from "../protocol/messages.ts";
import { createCSSSheet } from "./css-sheet.ts";
import { indexedList } from "./indexed-list.ts";

type StylesFrame = Extract<AppFrame, { t: "styles" }>;

interface HeadElement {
  readonly nodeType: number;
  readonly tagName: "HEAD";
  readonly nodeName: "HEAD";
  readonly children: StyleElement[];
  appendChild<T>(element: T): T;
  insertBefore<T>(element: T, reference?: unknown): T;
  append(...elements: unknown[]): void;
  prepend(element: unknown): void;
  contains(element: unknown): boolean;
  removeChild<T>(element: T): T;
}

interface StyleElement {
  nodeType: number;
  tagName: "STYLE";
  nodeName: "STYLE";
  parentNode: HeadElement | null;
  textContent: unknown;
  innerHTML: unknown;
  firstChild: { data: unknown };
  id: string;
  media: string;
  readonly sheet: StyleSheet | null;
  appendChild<T extends TextSource | null | undefined>(node: T): T;
  remove(): void;
  setAttribute(name: string, value: unknown): void;
  removeAttribute(name: string): void;
  getAttribute(name: string): string | null;
}

interface TextSource {
  data?: string;
  textContent?: string | null;
}

type StyleSheet = ReturnType<typeof createCSSSheet<StyleElement>>["sheet"];
const styleText = new WeakMap<StyleElement, () => string>();
function isStyle(element: unknown): element is StyleElement {
  return styleText.has(element as StyleElement);
}

const notifications = new WeakMap<HeadElement, () => void>();
const notify = (style: StyleElement) => {
  if (style.parentNode) notifications.get(style.parentNode)?.();
};

export function createHead(send: (frame: StylesFrame) => void, rewrite = (css: string) => css) {
  const styles: StyleElement[] = [];
  const styleSheets = indexedList((index) => styles[index]?.sheet ?? undefined, () => styles.length);
  const sendStyles = () => {
    const sheets: string[] = [];
    for (const style of styles) {
      if (style.sheet?.disabled) continue;
      const css = styleText.get(style)!();
      sheets.push(rewrite(style.media ? `@media ${style.media} {\n${css}\n}` : css));
    }
    send({ t: "styles", sheets });
  };
  let queued = false;
  // Edits within one task reach the host together. A forced layout can flush them early.
  const flush = () => {
    if (!queued) return;
    queued = false;
    sendStyles();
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
      return head.insertBefore(el);
    },
    insertBefore(el, reference = null) {
      if (reference !== null && !styles.includes(reference as StyleElement)) {
        throw new DOMException("Reference node is not a child of head", "NotFoundError");
      }
      if (el === reference || !isStyle(el)) return el;
      el.parentNode?.removeChild(el);
      const index = reference === null ? styles.length : styles.indexOf(reference as StyleElement);
      styles.splice(index, 0, el);
      el.parentNode = head;
      changed();
      return el;
    },
    append(...elements) {
      for (const element of elements) head.appendChild(element);
    },
    // Earlier sheets lose ties: ApexCharts puts its defaults first so the app's CSS wins.
    prepend(el) {
      head.insertBefore(el, styles[0] ?? null);
    },
    get children() {
      return styles.slice();
    },
    contains(el) {
      return el === head || styles.includes(el as StyleElement);
    },
    removeChild(el) {
      const style = el as StyleElement;
      const index = styles.indexOf(style);
      if (index >= 0) {
        styles.splice(index, 1);
        style.parentNode = null;
        changed();
      }
      return el;
    },
  };

  function createStyle(): StyleElement {
    const attrs = new Map<string, string>();
    let text = "";
    const style: StyleElement = {
      nodeType: 1,
      tagName: "STYLE",
      nodeName: "STYLE",
      parentNode: null,
      get textContent() {
        return text;
      },
      set textContent(value) {
        text = String(value ?? "");
        cssSheet.text(text);
      },
      get innerHTML() {
        return text;
      },
      set innerHTML(value) {
        style.textContent = value;
      },
      appendChild(node) {
        style.textContent = text + (node?.data ?? node?.textContent ?? "");
        return node;
      },
      // goober writes its CSS through the element's text node.
      firstChild: {
        get data() {
          return text;
        },
        set data(value) {
          style.textContent = value;
        },
      },
      // goober finds its sheet again as `window._goober`, the global a browser makes for an element id.
      get id() {
        return attrs.get("id") ?? "";
      },
      set id(value) {
        style.setAttribute("id", value);
      },
      get media() {
        return attrs.get("media") ?? "";
      },
      set media(value) {
        style.setAttribute("media", value);
      },
      remove() {
        style.parentNode?.removeChild(style);
      },
      setAttribute(name, value) {
        const key = String(name).toLowerCase();
        const text = String(value);
        if (attrs.get(key) === text) return;
        attrs.set(key, text);
        if (key === "id" && text) (globalThis as Record<string, unknown>)[text] ??= style;
        if (key === "media") notify(style);
      },
      removeAttribute(name) {
        const key = String(name).toLowerCase();
        if (attrs.delete(key) && key === "media") notify(style);
      },
      getAttribute(name) {
        return attrs.get(String(name).toLowerCase()) ?? null;
      },
      get sheet() {
        return style.parentNode ? cssSheet.sheet : null;
      },
    };
    const cssSheet = createCSSSheet(style, () => notify(style));
    styleText.set(style, cssSheet.css);
    return style;
  }

  // `resend` forces the current sheets out again without an edit: the font resolver uses it
  // when a remote or woff2 font finishes resolving, since rewriting happens in `flush`.
  const resend = () => {
    if (styles.length) sendStyles();
  };
  notifications.set(head, changed);
  return { head, createStyle, flush, resend, styleSheets, pending: () => queued };
}

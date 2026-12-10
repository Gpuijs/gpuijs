import { bindDetachedDocument } from "../dom/document-owner.ts";
import { Range, type EditingNode } from "../dom/editing.ts";
import { phased } from "../dom/event-dispatch.ts";
import type { HostElement } from "../dom/host-node.ts";
import { liveNodeList } from "../dom/indexed-list.ts";
import { createRenderer } from "../dom/renderer.ts";
import { escapeIdentifier } from "../dom/selectors.ts";
import { createTreeWalker } from "./tree-walker.ts";

const svgNamespace = "http://www.w3.org/2000/svg";
const headTags = new Set(["base", "link", "meta", "noscript", "script", "style", "template", "title"]);

export function createDetachedDocument(title?: string) {
  const renderer = createRenderer(() => {}, undefined, { offscreen: true });
  const root = renderer.createElement("html");
  const head = renderer.createElement("head");
  const body = renderer.createElement("body");
  root.append(head, body);
  const queryAll = (selector: string) => [...(root.matches(selector) ? [root] : []), ...root.querySelectorAll(selector)];
  const document = phased(Object.assign(new EventTarget(), {
    nodeType: 9,
    nodeName: "#document",
    readyState: "complete",
    defaultView: null,
    documentElement: root,
    head,
    body,
    createElement: (tag: string) => renderer.createElement(String(tag)),
    createElementNS: (namespace: string | null, tag: string) => renderer.createElement(String(tag), namespace === svgNamespace),
    createTextNode: renderer.createTextNode,
    createDocumentFragment: renderer.createDocumentFragment,
    createComment: renderer.createComment,
    createEvent: () => new Event(""),
    createRange: () => new Range(root as unknown as EditingNode),
    createTreeWalker,
    importNode<T extends HostElement>(node: T, deep?: boolean) {
      return renderer.adoptNode(node.cloneNode(deep));
    },
    implementation: documentImplementation,
    querySelector: (selector: string) => queryAll(selector)[0] ?? null,
    querySelectorAll: queryAll,
    getElementById(id: string) {
      const key = String(id);
      return key ? queryAll("#" + escapeIdentifier(key))[0] ?? null : null;
    },
    getElementsByTagName(tag: string) {
      const key = String(tag).toLowerCase();
      return liveNodeList(() => queryAll(key === "*" ? "*" : escapeIdentifier(key)));
    },
    getElementsByClassName(names: string) {
      const selector = String(names).trim().split(/[\t\n\f\r ]+/).filter(Boolean).map((name) => "." + escapeIdentifier(name)).join("");
      return liveNodeList(() => selector ? queryAll(selector) : []);
    },
    getElementsByName(name: string) {
      if (arguments.length === 0) throw new TypeError("getElementsByName requires a name");
      const key = String(name);
      return liveNodeList(() => queryAll("[name]").filter((node) => node.getAttribute("name") === key));
    },
    contains: (node: unknown) => node === document || root.contains(node as HostElement),
    getRootNode: () => document,
    elementFromPoint(x: number, y: number) {
      validatePoint(x, y);
      return null;
    },
    elementsFromPoint(x: number, y: number) {
      validatePoint(x, y);
      return [];
    },
    caretPositionFromPoint(x: number, y: number) {
      validatePoint(x, y);
      return null;
    },
    getSelection: () => null,
    activeElement: null,
    hasFocus: () => false,
  }, {
    ownerDocument: null,
    childNodes: [root],
    children: [root],
    firstElementChild: root,
    lastElementChild: root,
    firstChild: root,
    lastChild: root,
    parentNode: null,
    isConnected: true,
  }));
  Object.defineProperty(document, "title", {
    enumerable: true,
    get: () => head.querySelector("title")?.textContent?.replace(/[\t\n\f\r ]+/g, " ").trim() ?? "",
    set: (value: string) => {
      let element = head.querySelector("title");
      if (!element) element = head.appendChild(renderer.createElement("title"));
      element.textContent = String(value);
    },
  });
  Object.defineProperty(root, "parentNode", { get: () => document });
  const result = document as typeof document & { title: string };
  bindDetachedDocument(root, result as unknown as Document);
  if (title !== undefined) result.title = title;
  return result;
}

export const documentImplementation = {
  createHTMLDocument: createDetachedDocument,
  hasFeature: () => true,
};

export function parseHTMLDocument(markup: string) {
  const doc = createDetachedDocument();
  const template = doc.createElement("template");
  template.innerHTML = markup;
  distribute(template.content!.childNodes);
  return doc;

  function copy(source: HostElement, target: HostElement) {
    for (const name of source.getAttributeNames()) target.setAttribute(name, source.getAttribute(name)!);
  }

  function distribute(nodes: readonly HostElement[]) {
    let destination = doc.head;
    for (const node of [...nodes]) {
      switch (node.tag) {
        case "html":
          copy(node, doc.documentElement);
          distribute(node.childNodes);
          break;
        case "head":
          copy(node, doc.head);
          doc.head.append(...node.childNodes);
          break;
        case "body":
          copy(node, doc.body);
          doc.body.append(...node.childNodes);
          destination = doc.body;
          break;
        default:
          if (destination === doc.head && node.tag && headTags.has(node.tag)) {
            doc.head.append(node);
          } else if (destination === doc.body || (node.nodeType !== 8 && (node.tag || node.textContent?.trim()))) {
            destination = doc.body;
            destination.append(node);
          }
      }
    }
  }
}

function validatePoint(x: number, y: number) {
  if (!Number.isFinite(+x) || !Number.isFinite(+y)) throw new TypeError("elementFromPoint requires finite coordinates");
}

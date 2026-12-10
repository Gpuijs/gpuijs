import type { HostElement, NodeOperations } from "./host-node.ts";

const detachedDocuments = new WeakMap<NodeOperations, Document>();
const detachedRoots = new WeakMap<HostElement, Document>();

export function bindDetachedDocument(root: HostElement, document: Document) {
  detachedDocuments.set(root.dom, document);
  detachedRoots.set(root, document);
}

export function detachedDocumentFor(dom: NodeOperations) {
  return detachedDocuments.get(dom);
}

export function isWindowRoot(node: { tag?: string; hid?: number | null }) {
  return node.tag === "html" && node.hid === 0;
}

export function documentRootFor(node: HostElement) {
  return detachedRoots.get(node) ?? (isWindowRoot(node) ? globalThis.document : undefined);
}

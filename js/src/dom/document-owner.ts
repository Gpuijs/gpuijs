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

/** The first element matching in tree order, including the root itself. */
export function findElement(root: HostElement, matches: (element: HostElement) => boolean): HostElement | null {
  if (root.tag && matches(root)) return root;
  for (const child of root.kids ?? []) {
    if (!child.tag) continue;
    const found = findElement(child, matches);
    if (found) return found;
  }
  return null;
}

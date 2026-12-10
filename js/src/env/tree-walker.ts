export const nodeFilter = {
  SHOW_ALL: 0xffffffff, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4,
  SHOW_CDATA_SECTION: 8, SHOW_ENTITY_REFERENCE: 16, SHOW_ENTITY: 32,
  SHOW_PROCESSING_INSTRUCTION: 64, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256,
  SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024, SHOW_NOTATION: 2048,
  FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3,
};

const { FILTER_ACCEPT, FILTER_REJECT, FILTER_SKIP } = nodeFilter;
type End = "firstChild" | "lastChild";
type Side = "nextSibling" | "previousSibling";

export function createTreeWalker(root: Node, show = nodeFilter.SHOW_ALL, filter: NodeFilter | ((node: Node) => number) | null = null): TreeWalker {
  const whatToShow = show >>> 0;
  let filtering = false;
  const accept = (node: Node) => {
    if (filtering) throw new DOMException("TreeWalker filter is already running", "InvalidStateError");
    if (!(whatToShow & (1 << (node.nodeType - 1)))) return FILTER_SKIP;
    filtering = true;
    try {
      return typeof filter === "function" ? filter(node) : filter?.acceptNode(node) ?? FILTER_ACCEPT;
    } finally {
      filtering = false;
    }
  };

  // In the filtered tree, children of a skipped node are promoted to the nearest visible parent.
  function visibleSibling(start: Node | null, end: End, side: Side, boundary: Node): Node | null {
    let node = start;
    while (node) {
      const verdict = accept(node);
      if (verdict === FILTER_ACCEPT) return node;
      if (verdict === FILTER_SKIP && node[end]) {
        node = node[end];
        continue;
      }
      while (node && node !== boundary && !node[side]) node = node.parentNode;
      node = node && node !== boundary ? node[side] : null;
    }
    return null;
  }

  function child(end: End, side: Side): Node | null {
    const current = walker.currentNode;
    const next = visibleSibling(current[end], end, side, current);
    if (next) walker.currentNode = next;
    return next;
  }

  function sibling(end: End, side: Side): Node | null {
    let node = walker.currentNode;
    while (node !== root && node.parentNode) {
      const parent: Node = node.parentNode;
      const next = visibleSibling(node[side], end, side, parent);
      if (next) return walker.currentNode = next;
      if (parent === root || accept(parent) === FILTER_ACCEPT) break;
      node = parent;
    }
    return null;
  }

  const walker: TreeWalker = {
    root, whatToShow, filter: filter as NodeFilter | null,
    currentNode: root,
    firstChild: () => child("firstChild", "nextSibling"),
    lastChild: () => child("lastChild", "previousSibling"),
    nextSibling: () => sibling("firstChild", "nextSibling"),
    previousSibling: () => sibling("lastChild", "previousSibling"),
    parentNode() {
      let node = this.currentNode;
      while (node !== root && node.parentNode) {
        node = node.parentNode;
        if (accept(node) === FILTER_ACCEPT) return this.currentNode = node;
      }
      return null;
    },
    nextNode() {
      let node = this.currentNode;
      let verdict = FILTER_ACCEPT;
      for (;;) {
        if (verdict !== FILTER_REJECT && node.firstChild) {
          node = node.firstChild;
        } else {
          while (node !== root && node.parentNode && !node.nextSibling) node = node.parentNode;
          if (node === root || !node.nextSibling) return null;
          node = node.nextSibling;
        }
        verdict = accept(node);
        if (verdict === FILTER_ACCEPT) return this.currentNode = node;
      }
    },
    previousNode() {
      let node = this.currentNode;
      while (node !== root) {
        while (node.previousSibling) {
          node = node.previousSibling;
          let verdict = accept(node);
          while (verdict !== FILTER_REJECT && node.lastChild) {
            node = node.lastChild;
            verdict = accept(node);
          }
          if (verdict === FILTER_ACCEPT) return this.currentNode = node;
        }
        if (!node.parentNode) return null;
        node = node.parentNode;
        if (accept(node) === FILTER_ACCEPT) return this.currentNode = node;
      }
      return null;
    },
  };
  return walker;
}

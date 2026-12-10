// Child edits wait in `edits` until `kids` is read, then apply in one pass, over a linked list
// when there are many: a cleared list's rows leave one at a time and a keyed reorder moves
// hundreds of rows before one sibling, which splicing makes quadratic (a DOM's children are linked).
export type ChildEdit<Node> =
  | [kind: "append" | "remove", child: Node]
  | [kind: "insert", child: Node, before: Node];

export interface ChildList<Node> {
  edits?: ChildEdit<Node>[] | null;
  _kids?: Node[];
}

export function editChildren<Node>(parent: ChildList<Node>, ...edit: ChildEdit<Node>) {
  parent._kids ??= [];
  (parent.edits ??= []).push(edit);
}

export function settleKids<Node extends object>(n: ChildList<Node>) {
  const edits = n.edits;
  if (!edits?.length) return;
  n.edits = null;
  const kids = (n._kids ??= []);
  if (edits.length <= 8) {
    for (const [kind, c, before] of edits) {
      const at = kids.indexOf(c);
      if (at >= 0) kids.splice(at, 1);
      if (kind === "append") kids.push(c);
      // A sibling that isn't there puts it first, as `splice(-1 -> 0)` always did.
      else if (kind === "insert") kids.splice(Math.max(0, kids.indexOf(before)), 0, c);
    }
    return;
  }
  const next = new Map<Node, Node | null>();
  const prev = new Map<Node, Node | null>();
  let head: Node | null = kids[0] ?? null;
  let tail = kids.at(-1) ?? null;
  for (let i = 0; i < kids.length; i++) {
    next.set(kids[i], kids[i + 1] ?? null);
    prev.set(kids[i], kids[i - 1] ?? null);
  }
  const unlink = (c: Node) => {
    if (!next.has(c)) return;
    const p = prev.get(c) ?? null;
    const q = next.get(c) ?? null;
    p ? next.set(p, q) : (head = q);
    q ? prev.set(q, p) : (tail = p);
    next.delete(c);
    prev.delete(c);
  };
  const link = (c: Node, q: Node | null) => {
    const p = q ? prev.get(q) ?? null : tail;
    next.set(c, q);
    prev.set(c, p);
    p ? next.set(p, c) : (head = c);
    q ? prev.set(q, c) : (tail = c);
  };
  for (const [kind, c, before] of edits) {
    unlink(c);
    if (kind === "append") link(c, null);
    else if (kind === "insert") link(c, next.has(before) ? before : head);
  }
  n._kids = [];
  for (let c: Node | null = head; c; c = next.get(c) ?? null) n._kids.push(c);
}

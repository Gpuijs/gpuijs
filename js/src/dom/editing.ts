// Editable content and the DOM selection: `contenteditable` elements, `Range`, `Selection` and
// `MutationObserver`, as rich text editors (Lexical, ProseMirror/TipTap, Slate, Quill) use them.
// JS owns the document and the selection, as a browser's DOM does. The host draws the caret and
// the selected text, maps the pointer and vertical caret moves to (node, offset) points, and sends
// what is typed (src/editing.rs). Editing defaults (typing, Backspace, Enter, paste) run here,
// after `beforeinput`, which editors usually cancel to edit their own model instead.

import { clipboard } from "../native/native.ts";
import type { AppFrame, RangePart, RangeRect } from "../protocol/messages.ts";
import { DataTransfer } from "./data-transfer.ts";
import { hasMutationObservers, recordMutation } from "./mutation-observer.ts";
import { domRect } from "./resize-observer.ts";

export { MutationObserver } from "./mutation-observer.ts";

export interface EditingNode {
  hid?: number;
  tag?: string;
  text?: string;
  nodeType?: number;
  svg?: boolean;
  parent: EditingNode | null;
  kids?: EditingNode[];
  props?: Record<string, unknown>;
  previousSibling?: EditingNode | null;
  nextSibling?: EditingNode | null;
  outerHTML?: string;
  cloneNode?(deep?: boolean): EditingNode;
  setAttribute(name: string, value: string): void;
  getBoundingClientRect?(): DOMRect;
  readonly ownerDocument?: Document;
  readonly isConnected?: boolean;
  readonly dom?: EditingNodeOperations;
}

type TextEditingNode = EditingNode & { text: string; tag?: undefined };
type NodeRef = EditingNode | null;
type Point = [node: EditingNode, offset: number];
type Boundary = [node: NodeRef, offset: number];
type TextPiece = [node: TextEditingNode, start: number, end: number];
type SelectionFrame = Extract<AppFrame, { t: "selection" }>;

interface EditingNodeOperations {
  insert(parent: NodeRef, child: EditingNode, before: NodeRef): void;
  remove(parent: EditingNode, child: EditingNode): void;
  setText(node: EditingNode, text: string): void;
  createText(text: string): TextEditingNode;
  createElement(tag: string, svg?: boolean): EditingNode;
  createFragment(): EditingNode;
  inspectRange?(parts: readonly RangePart[]): readonly RangeRect[] | null;
}

interface EditingPrimitives extends EditingNodeOperations {
  root(): EditingNode;
  instance(id: number): EditingNode | undefined;
  focused(): NodeRef;
  setFocus(node: EditingNode): void;
  propagate(event: Event, target: EditingNode): void;
  fire(target: EditingNode, type: string): void;
  send(message: SelectionFrame): void;
  later(): void;
}

type TextReport =
  | { type: "caret"; node: number; offset: number; extend?: boolean; drag?: boolean; detail?: number }
  | { type: "textinput" | "composition"; text: string; replace?: readonly [start: number, end: number] };

interface KeyReport {
  key: string;
  metaKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
  ctrlKey?: boolean;
  caretTo?: readonly [id: number, offset: number];
}

interface InputFields {
  data?: string | null;
  dataTransfer?: DataTransfer | null;
  isComposing?: boolean;
  ranges?: StaticRange[];
}

// The renderer's node primitives and events (see `createEditing`).
let dom: EditingPrimitives;
let currentRangeRoot: (() => NodeRef) | undefined;

export function setRangeRoot(resolve: () => NodeRef) {
  currentRangeRoot = resolve;
}

const isText = (n: NodeRef | undefined): n is TextEditingNode => n != null && typeof n.text === "string" && n.tag === undefined && n.nodeType !== 8;
const kidsOf = (n?: NodeRef) => n?.kids ?? [];
const nodeLength = (n: NodeRef) => (isText(n) ? n.text.length : kidsOf(n).length);
const indexOf = (n: EditingNode) => kidsOf(n.parent).indexOf(n);
const domError = (message: string, name: string) => new DOMException(message, name);
const operationsFor = (node: NodeRef) => node?.dom ?? dom;

function isInclusiveAncestor(a: NodeRef, n: NodeRef) {
  for (; n; n = n.parent) if (n === a) return true;
  return false;
}
function chain(n: NodeRef) {
  const out = [];
  for (; n; n = n.parent) out.push(n);
  return out.reverse();
}
// -1 if `a` comes before `b` in tree order (an ancestor comes before its descendants).
function treeOrder(a: NodeRef, b: NodeRef) {
  if (a === b) return 0;
  const ca = chain(a);
  const cb = chain(b);
  if (ca[0] !== cb[0]) throw domError("boundary points have different roots", "WrongDocumentError");
  let i = 0;
  while (i < ca.length && i < cb.length && ca[i] === cb[i]) i++;
  if (i === ca.length) return -1;
  if (i === cb.length) return 1;
  return indexOf(ca[i]) < indexOf(cb[i]) ? -1 : 1;
}
/** Where boundary point (an, ao) is relative to (bn, bo): -1, 0 or 1, by the DOM's rules. */
export function comparePoints(an: NodeRef, ao: number, bn: NodeRef, bo: number): number {
  if (an === bn) return Math.sign(ao - bo);
  if (treeOrder(an, bn) > 0) return -comparePoints(bn, bo, an, ao);
  if (isInclusiveAncestor(an, bn)) {
    let child = bn;
    while (child && child.parent !== an) child = child.parent;
    if (child && indexOf(child) < ao) return 1;
  }
  return -1;
}
function commonAncestor(a: NodeRef, b: NodeRef) {
  for (let n = a; n; n = n.parent) if (isInclusiveAncestor(n, b)) return n;
  return null;
}
function* preorder(n: NodeRef): Generator<EditingNode> {
  if (!n) return;
  yield n;
  for (const k of [...kidsOf(n)]) yield* preorder(k);
}
// The text nodes a range covers, as [node, start, end], in order.
function* textPieces(r: Range): Generator<TextPiece> {
  const { startContainer: sc, startOffset: so, endContainer: ec, endOffset: eo } = r;
  if (sc === ec && isText(sc)) return void (yield [sc, so, eo]);
  for (const n of preorder(commonAncestor(sc, ec))) {
    if (!isText(n)) continue;
    if (n !== sc && comparePoints(n, 0, sc, so) < 0) continue;
    if (n !== ec && comparePoints(n, 0, ec, eo) >= 0) break;
    yield [n, n === sc ? so : 0, n === ec ? eo : n.text.length];
  }
}

function rangeParts(range: Range): RangePart[] {
  const { startContainer: start, startOffset, endContainer: end, endOffset } = range;
  if (start === end && isText(start)) {
    return start.hid == null ? [] : [{ kind: "text", id: start.hid, start: startOffset >>> 0, end: endOffset >>> 0 }];
  }
  if (range.collapsed) return [];
  const parts: RangePart[] = [];
  const walk = (parent: NodeRef, included: boolean) => {
    for (const [index, child] of kidsOf(parent).entries()) {
      if (!included && comparePoints(parent, index, end, endOffset) >= 0) break;
      if (!included && comparePoints(parent, index + 1, start, startOffset) <= 0) continue;
      const full = included || (comparePoints(parent, index, start, startOffset) >= 0
        && comparePoints(parent, index + 1, end, endOffset) <= 0);
      if (isText(child)) {
        const from = child === start ? startOffset : 0;
        const to = child === end ? endOffset : child.text.length;
        if (child.hid != null && from < to) parts.push({ kind: "text", id: child.hid, start: from >>> 0, end: to >>> 0 });
      } else {
        if (full && !included && child.tag && child.hid != null) parts.push({ kind: "element", id: child.hid });
        walk(child, full);
      }
    }
  };
  walk(range.commonAncestorContainer, false);
  return parts;
}

// Node edits through the renderer, so React-made nodes take them too and the host hears of them.
const setData = (n: EditingNode, text: string) => operationsFor(n).setText(n, text);
const insertAt = (parent: NodeRef, offset: number, child: EditingNode) => {
  if (parent) operationsFor(parent).insert(parent, child, kidsOf(parent)[offset] ?? null);
};
const removeNode = (n: EditingNode) => n.parent && operationsFor(n.parent).remove(n.parent, n);
function shallowClone(n: EditingNode) {
  const operations = operationsFor(n);
  if (isText(n)) return operations.createText(n.text);
  const copy = operations.createElement(n.tag ?? "", n.svg);
  for (const [k, v] of Object.entries(n.props ?? {})) if (typeof v === "string" && k !== "children") copy.setAttribute(k === "className" ? "class" : k, v);
  return copy;
}

function afterRemoval(start: NodeRef, offset: number, end: NodeRef): Boundary {
  if (!start || isInclusiveAncestor(start, end)) return [start, offset];
  let ref = start;
  while (ref.parent && !isInclusiveAncestor(ref.parent, end)) ref = ref.parent;
  return [ref.parent, indexOf(ref) + 1];
}

export class Range {
  declare startContainer: NodeRef;
  declare endContainer: NodeRef;
  declare startOffset: number;
  declare endOffset: number;

  static START_TO_START = 0;
  static START_TO_END = 1;
  static END_TO_END = 2;
  static END_TO_START = 3;
  constructor(root: NodeRef = currentRangeRoot?.() ?? dom?.root() ?? null) {
    this.startContainer = this.endContainer = root;
    this.startOffset = this.endOffset = 0;
  }
  get collapsed() {
    return this.startContainer === this.endContainer && this.startOffset === this.endOffset;
  }
  get commonAncestorContainer() {
    return commonAncestor(this.startContainer, this.endContainer);
  }
  setStart(node: NodeRef, offset: number) {
    offset >>>= 0;
    if (offset > nodeLength(node)) throw domError("offset is past the node's length", "IndexSizeError");
    this.startContainer = node;
    this.startOffset = offset;
    if (chain(node)[0] !== chain(this.endContainer)[0] || comparePoints(node, offset, this.endContainer, this.endOffset) > 0) {
      this.endContainer = node;
      this.endOffset = offset;
    }
    selection.touched(this);
  }
  setEnd(node: NodeRef, offset: number) {
    offset >>>= 0;
    if (offset > nodeLength(node)) throw domError("offset is past the node's length", "IndexSizeError");
    this.endContainer = node;
    this.endOffset = offset;
    if (chain(node)[0] !== chain(this.startContainer)[0] || comparePoints(node, offset, this.startContainer, this.startOffset) < 0) {
      this.startContainer = node;
      this.startOffset = offset;
    }
    selection.touched(this);
  }
  setStartBefore(n: EditingNode) {
    this.setStart(n.parent, indexOf(n));
  }
  setStartAfter(n: EditingNode) {
    this.setStart(n.parent, indexOf(n) + 1);
  }
  setEndBefore(n: EditingNode) {
    this.setEnd(n.parent, indexOf(n));
  }
  setEndAfter(n: EditingNode) {
    this.setEnd(n.parent, indexOf(n) + 1);
  }
  collapse(toStart = false) {
    if (toStart) [this.endContainer, this.endOffset] = [this.startContainer, this.startOffset];
    else [this.startContainer, this.startOffset] = [this.endContainer, this.endOffset];
    selection.touched(this);
  }
  selectNode(n: EditingNode) {
    const i = indexOf(n);
    this.setStart(n.parent, i);
    this.setEnd(n.parent, i + 1);
  }
  selectNodeContents(n: EditingNode) {
    this.setStart(n, 0);
    this.setEnd(n, nodeLength(n));
  }
  cloneRange() {
    const r = new Range();
    Object.assign(r, { startContainer: this.startContainer, startOffset: this.startOffset, endContainer: this.endContainer, endOffset: this.endOffset });
    return r;
  }
  compareBoundaryPoints(how: number, other: Range) {
    switch (how) {
      case Range.START_TO_START:
        return comparePoints(this.startContainer, this.startOffset, other.startContainer, other.startOffset);
      case Range.START_TO_END:
        return comparePoints(this.endContainer, this.endOffset, other.startContainer, other.startOffset);
      case Range.END_TO_END:
        return comparePoints(this.endContainer, this.endOffset, other.endContainer, other.endOffset);
      case Range.END_TO_START:
        return comparePoints(this.startContainer, this.startOffset, other.endContainer, other.endOffset);
      default:
        throw new TypeError("unknown boundary comparison");
    }
  }
  comparePoint(node: EditingNode, offset: number) {
    if (comparePoints(node, offset, this.startContainer, this.startOffset) < 0) return -1;
    return comparePoints(node, offset, this.endContainer, this.endOffset) > 0 ? 1 : 0;
  }
  isPointInRange(node: EditingNode, offset: number) {
    return chain(node)[0] === chain(this.startContainer)[0] && this.comparePoint(node, offset) === 0;
  }
  intersectsNode(n: EditingNode) {
    if (chain(n)[0] !== chain(this.startContainer)[0]) return false;
    if (!n.parent) return true;
    const i = indexOf(n);
    return comparePoints(n.parent, i, this.endContainer, this.endOffset) < 0 && comparePoints(n.parent, i + 1, this.startContainer, this.startOffset) > 0;
  }
  toString() {
    let s = "";
    for (const [n, a, b] of textPieces(this)) s += n.text.slice(a, b);
    return s;
  }
  // Top-level nodes wholly inside the range.
  contained() {
    const { startContainer: sc, startOffset: so, endContainer: ec, endOffset: eo } = this;
    const out: EditingNode[] = [];
    const walk = (n: NodeRef): void =>
      kidsOf(n).forEach((k, i) => {
        if (comparePoints(n, i, sc, so) >= 0 && comparePoints(n, i + 1, ec, eo) <= 0) out.push(k);
        else if (isInclusiveAncestor(k, sc) || isInclusiveAncestor(k, ec)) walk(k);
      });
    walk(this.commonAncestorContainer);
    return out;
  }
  deleteContents() {
    if (this.collapsed) return;
    const { startContainer: sc, startOffset: so, endContainer: ec, endOffset: eo } = this;
    if (sc === ec && isText(sc)) {
      setData(sc, sc.text.slice(0, so) + sc.text.slice(eo));
      return this.setEnd(sc, so);
    }
    let [node, offset] = afterRemoval(sc, so, ec);
    const doomed = this.contained();
    if (isText(sc)) setData(sc, sc.text.slice(0, so));
    for (const n of doomed) removeNode(n);
    if (isText(ec)) setData(ec, ec.text.slice(eo));
    if (isText(sc)) [node, offset] = [sc, so];
    this.setStart(node, Math.min(offset, nodeLength(node)));
    this.collapse(true);
  }
  // A fragment of copies of what the range covers, its partly covered ancestors cut down to it.
  cloneContents() {
    return this.copyContents(false);
  }
  extractContents() {
    return this.copyContents(true);
  }
  private copyContents(extract: boolean) {
    const { startContainer: start, startOffset, endContainer: end, endOffset } = this;
    const top = this.commonAncestorContainer;
    const operations = operationsFor(top);
    const frag = operations.createFragment();
    if (this.collapsed) return frag;

    const contained = extract ? new Set(this.contained()) : null;
    const writes: (() => void)[] = [];
    // Moving a node changes sibling indexes and can adjust the live selection. Resolve
    // the boundaries for all nodes before applying the extraction.
    const apply = (write: () => void) => { if (extract) writes.push(write); else write(); };
    const copy = (n: EditingNode, into: EditingNode): void => {
      if (contained?.has(n)) {
        return apply(() => {
          removeNode(n);
          operations.insert(into, n, null);
        });
      }
      if (isText(n)) {
        const text = n.text;
        const from = n === start ? startOffset : 0;
        const to = n === end ? endOffset : text.length;
        return apply(() => {
          operations.insert(into, operations.createText(text.slice(from, to)), null);
          if (extract) setData(n, text.slice(0, from) + text.slice(to));
        });
      }
      const c = n.cloneNode?.(false) ?? shallowClone(n);
      apply(() => operations.insert(into, c, null));
      for (const k of kidsOf(n)) if (this.intersectsNode(k)) copy(k, c);
    };
    if (isText(top)) copy(top, frag);
    else for (const k of kidsOf(top)) if (this.intersectsNode(k)) copy(k, frag);
    if (extract) {
      const [node, offset] = afterRemoval(start, startOffset, end);
      for (const write of writes) write();
      this.setStart(node, Math.min(offset, nodeLength(node)));
      this.collapse(true);
    }
    return frag;
  }
  insertNode(n: EditingNode) {
    let { startContainer: parent, startOffset: offset } = this;
    const wasCollapsed = this.collapsed;
    if (isText(parent)) {
      const tail = operationsFor(parent).createText(parent.text.slice(offset));
      setData(parent, parent.text.slice(0, offset));
      offset = indexOf(parent) + 1;
      parent = parent.parent;
      insertAt(parent, offset, tail);
    }
    if (n.nodeType === 11) {
      const kids = [...kidsOf(n)];
      for (const [i, k] of kids.entries()) insertAt(parent, offset + i, k);
      if (wasCollapsed) this.setEnd(parent, offset + kids.length);
    } else {
      insertAt(parent, offset, n);
      if (wasCollapsed) this.setEnd(parent, offset + 1);
    }
  }
  surroundContents(n: EditingNode) {
    const contents = this.extractContents();
    for (const k of [...kidsOf(n)]) removeNode(k);
    for (const k of [...kidsOf(contents)]) operationsFor(n).insert(n, k, null);
    this.insertNode(n);
    this.selectNode(n);
  }
  getBoundingClientRect() {
    const rects = this.getClientRects();
    if (!rects.length) return domRect();
    const visible = rects.filter((rect) => rect.width || rect.height);
    if (!visible.length) return rects[0];
    let { left, top, right, bottom } = visible[0];
    for (const rect of visible) {
      left = Math.min(left, rect.left);
      top = Math.min(top, rect.top);
      right = Math.max(right, rect.right);
      bottom = Math.max(bottom, rect.bottom);
    }
    return domRect({ x: left, y: top, width: right - left, height: bottom - top });
  }
  getClientRects() {
    const rects: DOMRect[] = [];
    const start = this.startContainer;
    if (start && start.isConnected !== false && this.endContainer?.isConnected !== false) {
      const parts = rangeParts(this);
      if (parts.length) {
        const native = start.dom?.inspectRange?.(parts);
        if (native) {
          for (const [x, y, width, height] of native) rects.push(domRect({ x, y, width, height }));
        } else {
          const element = isText(start) ? start.parent : start;
          const box = element?.getBoundingClientRect?.();
          if (box) rects.push(box);
        }
      }
    }
    return Object.assign(rects, { item: (index: number) => rects[index >>> 0] ?? null });
  }
  createContextualFragment(markup: string) {
    const t = (this.startContainer?.ownerDocument ?? globalThis.document).createElement("template");
    t.innerHTML = markup;
    return t.content;
  }
  detach() {}
}

export class StaticRange {
  declare readonly startContainer: NodeRef;
  declare readonly endContainer: NodeRef;
  declare readonly startOffset: number;
  declare readonly endOffset: number;

  constructor({ startContainer, startOffset, endContainer, endOffset }: Pick<Range, "startContainer" | "startOffset" | "endContainer" | "endOffset">) {
    Object.assign(this, { startContainer, startOffset, endContainer, endOffset });
  }
  get collapsed() {
    return this.startContainer === this.endContainer && this.startOffset === this.endOffset;
  }
}

class DOMRect {
  x = 0;
  y = 0;
  width = 0;
  height = 0;
  top = 0;
  left = 0;
  right = 0;
  bottom = 0;
}

/** The document's selection: one range and its direction. */
export class Selection {
  #range: Range | null = null;
  #backward = false;
  #anchor(): Boundary {
    const r = this.#range;
    if (!r) return [null, 0];
    return this.#backward ? [r.endContainer, r.endOffset] : [r.startContainer, r.startOffset];
  }
  #focus(): Boundary {
    const r = this.#range;
    if (!r) return [null, 0];
    return this.#backward ? [r.startContainer, r.startOffset] : [r.endContainer, r.endOffset];
  }
  get rangeCount() {
    return this.#range ? 1 : 0;
  }
  get anchorNode() {
    return this.#range ? this.#anchor()[0] : null;
  }
  get anchorOffset() {
    return this.#range ? this.#anchor()[1] : 0;
  }
  get focusNode() {
    return this.#range ? this.#focus()[0] : null;
  }
  get focusOffset() {
    return this.#range ? this.#focus()[1] : 0;
  }
  get isCollapsed() {
    return !this.#range || this.#range.collapsed;
  }
  get type() {
    return !this.#range ? "None" : this.#range.collapsed ? "Caret" : "Range";
  }
  get direction() {
    return !this.#range || this.#range.collapsed ? "none" : this.#backward ? "backward" : "forward";
  }
  getRangeAt(i: number) {
    if (i !== 0 || !this.#range) throw domError("no range at that index", "IndexSizeError");
    return this.#range;
  }
  addRange(r: Range) {
    if (this.#range) return;
    this.#set(r, false);
  }
  removeRange(r: Range) {
    if (r === this.#range) this.#set(null, false);
  }
  removeAllRanges() {
    if (this.#range) this.#set(null, false);
  }
  empty() {
    this.removeAllRanges();
  }
  collapse(node: NodeRef, offset = 0) {
    if (!node) return this.removeAllRanges();
    const r = new Range();
    r.setStart(node, offset);
    r.setEnd(node, offset);
    this.#set(r, false);
  }
  setPosition(node: NodeRef, offset: number) {
    this.collapse(node, offset);
  }
  collapseToStart() {
    if (this.#range) this.collapse(this.#range.startContainer, this.#range.startOffset);
  }
  collapseToEnd() {
    if (this.#range) this.collapse(this.#range.endContainer, this.#range.endOffset);
  }
  extend(node: NodeRef, offset = 0) {
    if (!this.#range) throw domError("nothing is selected", "InvalidStateError");
    const [an, ao] = this.#anchor();
    this.setBaseAndExtent(an, ao, node, offset);
  }
  setBaseAndExtent(an: NodeRef, ao: number, fn: NodeRef, fo: number) {
    const r = new Range();
    const backward = comparePoints(fn, fo, an, ao) < 0;
    r.setStart(backward ? fn : an, backward ? fo : ao);
    r.setEnd(backward ? an : fn, backward ? ao : fo);
    this.#set(r, backward);
  }
  selectAllChildren(n: EditingNode) {
    this.setBaseAndExtent(n, 0, n, nodeLength(n));
  }
  containsNode(n: EditingNode, partly = false) {
    const r = this.#range;
    if (!r || !n.parent || chain(n)[0] !== chain(r.startContainer)[0]) return false;
    const i = indexOf(n);
    if (partly) return r.intersectsNode(n);
    return comparePoints(n.parent, i, r.startContainer, r.startOffset) >= 0 && comparePoints(n.parent, i + 1, r.endContainer, r.endOffset) <= 0;
  }
  deleteFromDocument() {
    this.#range?.deleteContents();
  }
  // Moves the focus (or the caret, for "move") as arrow keys do; lines are the caret's block.
  // shortcut: "line" granularity moves to the block's ends; the host knows wrapped lines.
  modify(alter: string, direction: string, granularity: string) {
    if (!this.#range) return;
    const host = editingHost(this.focusNode);
    const forward = direction === "forward" || direction === "right";
    const to = moved([this.focusNode, this.focusOffset], forward, granularity, host);
    if (!to) return;
    if (alter === "extend") this.extend(...to);
    else this.collapse(...to);
  }
  toString() {
    return this.#range?.toString() ?? "";
  }
  #set(r: Range | null, backward: boolean) {
    this.#range = r;
    this.#backward = backward;
    changed();
  }
  /** A range of this selection's was set through its own methods. */
  touched(r: Range) {
    if (r === this.#range) changed();
  }
  /** The live range, for the renderer's node edits to keep current. */
  get live() {
    return this.#range;
  }
}

/** The document's selection (`getSelection()`). */
export const selection = new Selection();
let selectionNotice: ReturnType<typeof setTimeout> | null = null;
// `selectionchange` fires on `document` in a later task, once for any number of changes.
function changed() {
  mirrorDirty = true;
  dom?.later();
  selectionNotice ??= setTimeout(() => {
    selectionNotice = null;
    globalThis.document?.dispatchEvent?.(new Event("selectionchange"));
  });
}

// --- Keeping the selection where it was as nodes change (the DOM's live range rules) ---
// shortcut: only the selection's range is live; other ranges keep their offsets.

function adjust(fix: (node: NodeRef, offset: number) => Boundary | null) {
  const r = selection.live;
  if (!r) return;
  const [s, e] = [fix(r.startContainer, r.startOffset), fix(r.endContainer, r.endOffset)];
  if (s) [r.startContainer, r.startOffset] = s;
  if (e) [r.endContainer, r.endOffset] = e;
  if (s || e) changed();
}

/** Before `child` leaves `parent`. */
function removing(parent: EditingNode, child: EditingNode) {
  if (hasMutationObservers()) recordMutation("childList", parent, () => ({ removedNodes: [child], previousSibling: child.previousSibling ?? null, nextSibling: child.nextSibling ?? null }));
  const r = selection.live;
  if (!r) return;
  // Only a point after another child of `parent`, or inside `child`, moves. Reading the index
  // otherwise would settle `parent`'s batched child edits on every removal (a cleared list).
  const touches = (n: NodeRef, o: number) => (n === parent && o > 0) || isInclusiveAncestor(child, n);
  if (!touches(r.startContainer, r.startOffset) && !touches(r.endContainer, r.endOffset)) return;
  const i = indexOf(child);
  adjust((n, o) => (isInclusiveAncestor(child, n) ? [parent, i] : n === parent && o > i ? [n, o - 1] : null));
}
/** After `child` joined `parent`. */
function inserted(parent: EditingNode, child: EditingNode) {
  if (hasMutationObservers()) recordMutation("childList", parent, () => ({ addedNodes: [child], previousSibling: child.previousSibling ?? null, nextSibling: child.nextSibling ?? null }));
  const r = selection.live;
  if (!r || (r.startContainer !== parent && r.endContainer !== parent)) return;
  const i = indexOf(child);
  adjust((n, o) => (n === parent && o > i ? [n, o + 1] : null));
}
/** After a text node's data went from `old` to its current text: points in it move as the DOM's
 * "replace data" moves them, for the part that changed. */
function textChanged(n: TextEditingNode, old: string) {
  if (hasMutationObservers()) recordMutation("characterData", n, () => ({ oldValue: old }));
  const r = selection.live;
  if (!r || (r.startContainer !== n && r.endContainer !== n)) return;
  const now = n.text;
  let p = 0;
  while (p < old.length && p < now.length && old[p] === now[p]) p++;
  let s = 0;
  while (s < old.length - p && s < now.length - p && old[old.length - 1 - s] === now[now.length - 1 - s]) s++;
  const [count, added] = [old.length - p - s, now.length - p - s];
  adjust((node, o) => (node !== n ? null : o > p && o <= p + count ? [n, p] : o > p + count ? [n, o + added - count] : null));
}
function attributeChanged(n: EditingNode, name: string, old: unknown) {
  if (hasMutationObservers()) recordMutation("attributes", n, () => ({ attributeName: name, oldValue: old as string | null }));
}

// --- MutationObserver ---

// --- Editing hosts ---

const EDITABLE = new Set(["", "true", "plaintext-only"]);
function editableAttr(n: NodeRef) {
  const v = n?.props?.contentEditable ?? n?.props?.contenteditable;
  return v == null ? null : String(v).toLowerCase();
}
/** Whether a node's content can be edited: inside an element with `contenteditable`. */
export function isContentEditable(n: NodeRef) {
  for (let x = isText(n) ? n.parent : n; x; x = x.parent) {
    const v = editableAttr(x);
    if (v === "false") return false;
    if (v != null && v !== "inherit") return EDITABLE.has(v);
  }
  return false;
}
/** The outermost editable element around `n`, which takes focus and the `beforeinput`/`input` events. */
export function editingHost(n: NodeRef) {
  let x = isText(n) ? n?.parent : n;
  if (!x || !isContentEditable(x)) return null;
  while (x.parent && isContentEditable(x.parent)) x = x.parent;
  return x;
}
const plainOnly = (host: EditingNode) => editableAttr(host) === "plaintext-only";

const BLOCKS = new Set("address article aside blockquote dd div dl dt figcaption figure footer form h1 h2 h3 h4 h5 h6 header li main nav ol p pre section table td th tr ul".split(" "));
function blockOf(n: NodeRef, host: EditingNode) {
  let x = isText(n) ? n.parent : n;
  while (x && x !== host && !BLOCKS.has(x.tag ?? "")) x = x.parent;
  return x ?? host;
}
// The caret stops: text nodes and line breaks, in order.
function leaves(host: EditingNode) {
  return [...preorder(host)].filter((n) => isText(n) || n.tag === "br");
}
const hasContent = (block: EditingNode) => leaves(block).some((n) => n.tag === "br" || Boolean(n.text?.length));

type SegmentUnit = NonNullable<Intl.SegmenterOptions["granularity"]>;
const segmenters: Partial<Record<SegmentUnit, Intl.Segmenter>> = {};
const segmenter = (granularity: SegmentUnit) => (segmenters[granularity] ??= new Intl.Segmenter(undefined, { granularity }));
function nextBoundary(text: string, offset: number, forward: boolean, granularity: SegmentUnit) {
  const breaks = [0];
  for (const { index, isWordLike } of segmenter(granularity).segment(text)) if (granularity !== "word" || isWordLike || index > 0) breaks.push(index);
  breaks.push(text.length);
  const unique = [...new Set(breaks)].sort((a, b) => a - b);
  if (granularity === "word") {
    // A word step lands at the next word's end going forward, its start going back.
    const words = [...segmenter("word").segment(text)].filter((s) => s.isWordLike);
    if (forward) return words.map((w) => w.index + w.segment.length).find((e) => e > offset) ?? null;
    return words.map((w) => w.index).findLast((s) => s < offset) ?? null;
  }
  return forward ? (unique.find((b) => b > offset) ?? null) : (unique.findLast((b) => b < offset) ?? null);
}

// A point as the caret's: in a text node, or before a line break, when there is one at or near it.
function leafPoint(node: EditingNode, offset: number): Point {
  if (isText(node)) return [node, offset];
  const kids = kidsOf(node);
  const at = kids[offset];
  if (at) return isText(at) || at.tag === "br" ? [at, 0] : leafPoint(at, 0);
  const before = kids[offset - 1];
  if (!before) return [node, offset];
  if (isText(before)) return [before, before.text.length];
  if (before.tag === "br") return [before, 0];
  return leafPoint(before, nodeLength(before));
}
// A (text node | <br>, offset) as a DOM point.
const domPoint = (leaf: EditingNode, offset: number): Boundary => (leaf.tag === "br" ? [leaf.parent, indexOf(leaf) + offset] : [leaf, offset]);

/** Where the caret goes from `point`, one `granularity` step on: null at the host's end. */
function moved([node, offset]: Boundary, forward: boolean, granularity: string, host: NodeRef): Boundary | null {
  if (!host || !node) return null;
  const [leaf, at] = leafPoint(node, offset);
  if (granularity === "line" || granularity === "lineboundary" || granularity === "paragraph" || granularity === "paragraphboundary") {
    const block = blockOf(leaf, host);
    return forward ? [block, nodeLength(block)] : [block, 0];
  }
  if (granularity === "documentboundary") return forward ? [host, nodeLength(host)] : [host, 0];
  const unit = granularity === "word" ? "word" : "grapheme";
  if (isText(leaf)) {
    const b = nextBoundary(leaf.text, at, forward, unit);
    if (b != null) return [leaf, b];
  }
  const all = leaves(host);
  let i = all.indexOf(leaf);
  if (i < 0) return null;
  // A line break is a step of its own: past it is the next line's start.
  if (leaf.tag === "br" && forward) {
    const next = all[i + 1];
    return next ? (isText(next) ? [next, 0] : domPoint(next, 0)) : domPoint(leaf, 1);
  }
  const block = blockOf(leaf, host);
  for (i += forward ? 1 : -1; i >= 0 && i < all.length; i += forward ? 1 : -1) {
    const n = all[i];
    const crossed = blockOf(n, host) !== block;
    // Past a line break in the same block is the next line's start; else the caret stops before it.
    if (n.tag === "br") return domPoint(n, forward && !crossed ? 1 : 0);
    if (!isText(n) || !n.text.length) continue;
    // Into another block the step is the block boundary itself; within one it passes a character.
    if (crossed) return [n, forward ? 0 : n.text.length];
    const b = nextBoundary(n.text, forward ? 0 : n.text.length, forward, unit);
    return [n, b ?? (forward ? n.text.length : 0)];
  }
  return null;
}

// --- Editing actions ---

const inputEvent = (type: string, fields: InputFields & { inputType: string; cancelable?: boolean }) => {
  const { cancelable = false, ranges = [], ...rest } = fields;
  return Object.assign(new Event(type, { bubbles: true, cancelable, composed: true }), {
    data: null,
    dataTransfer: null,
    isComposing: false,
    ...rest,
    getTargetRanges: () => ranges,
  });
};
const staticRange = (r: Range) => new StaticRange(r);

// `beforeinput` at the editing host; false if a listener cancelled it.
function beforeInput(host: EditingNode, inputType: string, fields: InputFields = {}) {
  const r = selection.live;
  const e = inputEvent("beforeinput", { inputType, cancelable: !fields.isComposing, ranges: r ? [staticRange(r)] : [], ...fields });
  dom.propagate(e, host);
  return !e.defaultPrevented;
}
function input(host: EditingNode, inputType: string, fields: InputFields = {}) {
  dom.propagate(inputEvent("input", { inputType, ...fields }), host);
  dom.fire(host, "input");
}
// `beforeinput`, the default if nobody cancelled it, then `input`.
function edit(host: EditingNode, inputType: string, fields: InputFields, run: () => void) {
  if (!beforeInput(host, inputType, fields)) return;
  run();
  input(host, inputType, fields);
}

// The selection's text and markup removed, merging the blocks at its ends; the caret goes there.
function deleteSelection(host: EditingNode) {
  const r = selection.live;
  if (!r || r.collapsed) return;
  // The block the caret must land in is the first covered content's, not the range start's own:
  // a select-all's start is the host itself, whose wrapper must not be the answer.
  const firstCovered = isText(r.startContainer) ? r.startContainer : kidsOf(r.startContainer)[r.startOffset];
  const startBlock = firstCovered ? blockOf(firstCovered, host) : blockOf(r.startContainer, host);
  const endBlock = blockOf(r.endContainer, host);
  r.deleteContents();
  const [node, offset] = [r.startContainer, r.startOffset];
  if (startBlock !== endBlock && isInclusiveAncestor(host, endBlock) && isInclusiveAncestor(host, startBlock)) mergeBlocks(startBlock, endBlock);
  // A selection covering the start block whole deletes its element with the rest — typing over
  // a select-all then drops bare text into the host. A browser keeps the first block's wrapper:
  // recreate it empty where the caret is and put the caret inside.
  if (startBlock !== host && !isInclusiveAncestor(host, startBlock)) {
    const clone = shallowClone(startBlock);
    insertAt(node, offset, clone);
    dom.insert(clone, dom.createElement("br"), null);
    selection.collapse(clone, 0);
    return;
  }
  if (!hasContent(startBlock)) dom.insert(startBlock, dom.createElement("br"), null);
  selection.collapse(node?.parent || node === host ? node : startBlock, Math.min(offset, nodeLength(node)));
}
// `into` takes what is left of `from`, which goes (with ancestors it leaves empty).
function mergeBlocks(into: EditingNode, from: EditingNode) {
  const last = kidsOf(into).at(-1);
  if (last?.tag === "br") removeNode(last);
  for (const k of [...kidsOf(from)]) dom.insert(into, k, null);
  let gone = from;
  while (gone.parent && kidsOf(gone.parent).length === 1 && !isInclusiveAncestor(gone.parent, into)) gone = gone.parent;
  removeNode(gone);
}

function insertText(host: EditingNode, text: string) {
  deleteSelection(host);
  let [node, offset] = [selection.focusNode, selection.focusOffset];
  if (!node) return;
  // An empty block's line break only held it open; text takes its place.
  const block = blockOf(node, host);
  const last = leaves(block).at(-1);
  const placeholder = text && last?.tag === "br" && !hasText(block) ? last : null;
  if (!isText(node)) {
    const kids = kidsOf(node);
    const [before, after] = [kids[offset - 1], kids[offset]];
    if (isText(before)) [node, offset] = [before, before.text.length];
    else if (isText(after)) [node, offset] = [after, 0];
    else {
      const t = dom.createText("");
      insertAt(node, offset, t);
      [node, offset] = [t, 0];
    }
  }
  if (!isText(node)) return;
  setData(node, node.text.slice(0, offset) + text + node.text.slice(offset));
  if (placeholder) removeNode(placeholder);
  selection.collapse(node, offset + text.length);
}
const hasText = (block: EditingNode) => leaves(block).some((n) => isText(n) && n.text.length);

// Enter: the block splits at the caret, its inline ancestors with it.
function insertParagraph(host: EditingNode) {
  deleteSelection(host);
  const [node, offset] = [selection.focusNode, selection.focusOffset];
  const block = blockOf(node, host);
  if (block === host || plainOnly(host)) return insertLineBreak(host);
  let cur = node;
  let off = offset;
  let right: NodeRef = null;
  if (isText(cur)) {
    const tail = cur.text.slice(off);
    setData(cur, cur.text.slice(0, off));
    right = tail ? dom.createText(tail) : null;
    [off, cur] = [indexOf(cur) + 1, cur.parent];
  }
  while (cur) {
    const clone = shallowClone(cur);
    if (right) dom.insert(clone, right, null);
    for (const k of kidsOf(cur).slice(off)) dom.insert(clone, k, null);
    if (cur === block) {
      insertAt(block.parent, indexOf(block) + 1, clone);
      for (const b of [block, clone]) if (!hasContent(b)) dom.insert(b, dom.createElement("br"), null);
      const [leaf, at] = leafPoint(clone, 0);
      return selection.collapse(...domPoint(leaf, at));
    }
    [right, off, cur] = [clone, indexOf(cur) + 1, cur.parent];
  }
}

// Shift+Enter: a `<br>`, and another after it at a block's end, which gives the new line its height.
function insertLineBreak(host: EditingNode) {
  deleteSelection(host);
  let [node, offset] = [selection.focusNode, selection.focusOffset];
  if (isText(node)) {
    if (offset < node.text.length) {
      const tail = dom.createText(node.text.slice(offset));
      setData(node, node.text.slice(0, offset));
      insertAt(node.parent, indexOf(node) + 1, tail);
    }
    [node, offset] = [node.parent, indexOf(node) + (offset > 0 ? 1 : 0)];
  }
  const br = dom.createElement("br");
  insertAt(node, offset, br);
  const block = blockOf(br, host);
  if (leaves(block).at(-1) === br) dom.insert(br.parent, dom.createElement("br"), kidsOf(br.parent)[indexOf(br) + 1] ?? null);
  selection.collapse(node, offset + 1);
}

// Backspace or Delete with nothing selected: the selection grows by one step first.
function deleteStep(host: EditingNode, forward: boolean, granularity: string) {
  if (selection.isCollapsed) {
    const to = moved([selection.focusNode, selection.focusOffset], forward, granularity, host);
    if (!to) return;
    selection.extend(...to);
  }
  deleteSelection(host);
}

const LINE = "lineboundary";
const DELETIONS = {
  deleteContentBackward: [false, "character"],
  deleteContentForward: [true, "character"],
  deleteWordBackward: [false, "word"],
  deleteWordForward: [true, "word"],
  deleteSoftLineBackward: [false, LINE],
  deleteSoftLineForward: [true, LINE],
} as const;

function deletion(host: EditingNode, inputType: keyof typeof DELETIONS) {
  const [forward, granularity] = DELETIONS[inputType];
  // The ranges it removes, for `getTargetRanges()`.
  if (!selection.isCollapsed) return edit(host, inputType, {}, () => deleteSelection(host));
  const to = moved([selection.focusNode, selection.focusOffset], forward, granularity, host);
  if (!to) return;
  const r = new Range();
  const [fn, fo] = [selection.focusNode, selection.focusOffset];
  if (forward) r.setStart(fn, fo), r.setEnd(...to);
  else r.setStart(...to), r.setEnd(fn, fo);
  edit(host, inputType, { ranges: [staticRange(r)] }, () => deleteStep(host, forward, granularity));
}

// --- Clipboard: the system's, through the host; the app's own HTML kept for pasting back ---

// What this app last put on the clipboard: its HTML comes back when the text there is still that.
// The system clipboard is the host's (gpui reads and writes it on every platform); the reads
// and writes cross as async requests, so a paste inserts a roundtrip after the keypress —
// keystrokes in between land first, as the paste is not yet there to receive them.
let copied: Record<string, string> | null = null;
async function readClipboard() {
  const data = new DataTransfer();
  let text = "";
  try {
    text = await clipboard.readText();
  } catch {}
  data.setData("text/plain", text);
  if (copied?.["text/plain"] === text) for (const [k, v] of Object.entries(copied)) data.setData(k, v);
  return data;
}
function writeClipboard(data: DataTransfer) {
  const text = data.getData("text/plain");
  clipboard.writeText(text).catch(() => {});
  copied = Object.fromEntries(data.types.map((t) => [t, data.getData(t)]));
}
function selectionHtml() {
  const frag = selection.live?.cloneContents();
  return kidsOf(frag).map((k) => (isText(k) ? k.text.replace(/&/g, "&amp;").replace(/</g, "&lt;") : (k.outerHTML ?? ""))).join("");
}
function clipboardEvent(host: EditingNode, type: "copy" | "cut" | "paste", data: DataTransfer) {
  const e = Object.assign(new Event(type, { bubbles: true, cancelable: true, composed: true }), { clipboardData: data });
  dom.propagate(e, host);
  return !e.defaultPrevented;
}
function copy(host: EditingNode, cut: boolean) {
  if (selection.isCollapsed) return;
  const data = new DataTransfer();
  if (clipboardEvent(host, cut ? "cut" : "copy", data)) {
    data.setData("text/plain", selection.toString());
    data.setData("text/html", selectionHtml());
    writeClipboard(data);
    if (cut) edit(host, "deleteByCut", {}, () => deleteSelection(host));
  } else if (data.types.length) {
    writeClipboard(data);
  }
}
async function paste(host: EditingNode) {
  const data = await readClipboard();
  if (!clipboardEvent(host, "paste", data)) return;
  // shortcut: pastes as text, line by line; parse `text/html` when pasted markup must keep its formatting.
  edit(host, "insertFromPaste", { dataTransfer: data }, () => {
    const lines = data.getData("text/plain").replace(/\r\n?/g, "\n").split("\n");
    lines.forEach((line, i) => {
      if (i) insertParagraph(host);
      if (line) insertText(host, line);
    });
  });
}

// --- Composition (IME) ---

let composing: { node: NodeRef; start: number; length: number } | null = null;
function compose(host: EditingNode, text: string, done: boolean) {
  if (!composing) {
    if (done) return edit(host, "insertText", { data: text }, () => insertText(host, text));
    dom.propagate(Object.assign(new Event("compositionstart", { bubbles: true }), { data: selection.toString() }), host);
    insertText(host, "");
    composing = { node: selection.focusNode, start: selection.focusOffset, length: 0 };
  }
  const { node, start, length } = composing;
  const fields = { data: text, isComposing: !done };
  beforeInput(host, "insertCompositionText", { ...fields, isComposing: true });
  if (isText(node)) {
    setData(node, node.text.slice(0, start) + text + node.text.slice(start + length));
    selection.collapse(node, start + text.length);
  }
  composing.length = text.length;
  if (!done) dom.propagate(Object.assign(new Event("compositionupdate", { bubbles: true }), { data: text }), host);
  input(host, "insertCompositionText", fields);
  if (done) {
    composing = null;
    dom.propagate(Object.assign(new Event("compositionend", { bubbles: true }), { data: text }), host);
  }
}

// --- Host messages: the caret drawn, and what the host reports ---

let mirrorDirty = true;
let mirrored = "";
function mirror(): SelectionFrame {
  const focused = dom.focused();
  const host = focused && isContentEditable(focused) ? editingHost(focused) : null;
  const r = selection.live;
  const ranges: [number, number, number][] = [];
  const msg: SelectionFrame = { t: "selection", host: host?.hid ?? null, caret: null, ranges };
  const focus = selection.focusNode;
  if (host && r && focus && isInclusiveAncestor(host, r.startContainer) && isInclusiveAncestor(host, r.endContainer)) {
    const [leaf, at] = leafPoint(focus, selection.focusOffset);
    if (leaf.hid != null) msg.caret = [leaf.hid, at];
    if (!r.collapsed) for (const [n, a, b] of textPieces(r)) if (b > a && n.hid != null) ranges.push([n.hid, a, b]);
  }
  return msg;
}

// A word, or the block, around a point (double and triple clicks).
function selectAround(host: EditingNode, node: NodeRef, offset: number, detail: number) {
  if (detail >= 3) {
    const block = blockOf(node, host);
    return selection.setBaseAndExtent(block, 0, block, nodeLength(block));
  }
  if (!isText(node)) return selection.collapse(node, offset);
  const word = [...segmenter("word").segment(node.text)].find((s) => s.index <= offset && offset <= s.index + s.segment.length && (s.isWordLike || s.index + s.segment.length > offset));
  if (!word) return selection.collapse(node, offset);
  selection.setBaseAndExtent(node, word.index, node, word.index + word.segment.length);
}

/**
 * Editing for the renderer: `primitives` are its node edits (`insert`, `remove`, `setText`,
 * `createText`, `createElement`, `createFragment`), `root()`, `instance(id)`, `focused()`,
 * `setFocus(node)`, `propagate(event, target)` (DOM listeners), `fire(target, type)` (React
 * handlers), `send(msg)` and `later()` (a flush at the end of the task).
 */
export function createEditing(primitives: EditingPrimitives, offscreen = false) {
  if (!offscreen) dom = primitives;
  return {
    selection,
    removing,
    inserted,
    textChanged,
    attributeChanged,
    /** Sends the host the selection to draw, when it changed. */
    sync() {
      if (offscreen || !mirrorDirty) return;
      mirrorDirty = false;
      const msg = mirror();
      const text = JSON.stringify(msg);
      if (text !== mirrored) {
        mirrored = text;
        dom.send(msg);
      }
    },
    /** Focus moved: an editing host taking it without a caret inside gets one at its start. */
    focusChanged(node: NodeRef) {
      if (offscreen) return;
      mirrorDirty = true;
      const host = node && isContentEditable(node) ? editingHost(node) : null;
      const r = selection.live;
      if (host && !(r && isInclusiveAncestor(host, r.startContainer))) {
        const [leaf, at] = leafPoint(host, 0);
        selection.collapse(...domPoint(leaf, at));
      }
    },
    /** A host event for an editing host: `caret` (a press or drag placed it), `textinput`, `composition`. */
    hostEvent(target: EditingNode, msg: TextReport) {
      if (offscreen) return;
      const host = editingHost(target) ?? target;
      if (msg.type === "caret") {
        const n = dom.instance(msg.node);
        if (!n) return;
        if (dom.focused() !== host && !isInclusiveAncestor(host, dom.focused())) dom.setFocus(host);
        const [node, offset] = domPoint(n, Math.min(msg.offset, nodeLength(n)));
        const detail = msg.detail ?? 0;
        if ((msg.extend || msg.drag) && selection.rangeCount) selection.extend(node, offset);
        else if (detail >= 2) selectAround(host, node, offset, detail);
        else selection.collapse(node, offset);
        return;
      }
      if (editingHost(dom.focused()) !== host) return;
      if (msg.type === "composition") return compose(host, msg.text, false);
      // Return, Tab and other control characters arrive as keys.
      if (/^[\x00-\x1f\x7f]*$/.test(msg.text)) return;
      if (composing) return compose(host, msg.text, true);
      // The input method replacing text before the caret in its node (an accent picked for a letter).
      const node = selection.focusNode;
      if (msg.replace && isText(node)) selection.setBaseAndExtent(node, Math.min(msg.replace[0], node.text.length), node, Math.min(msg.replace[1], node.text.length));
      edit(host, "insertText", { data: msg.text }, () => insertText(host, msg.text));
    },
    /** A key the focused element's listeners didn't cancel: the editing it does by default. */
    keydown(msg: KeyReport) {
      if (offscreen) return false;
      const host = editingHost(dom.focused());
      if (!host || composing) return false;
      const { key, metaKey: meta, altKey: alt, shiftKey: shift, ctrlKey: ctrl } = msg;
      const command = meta || ctrl;
      const go = (forward: boolean, granularity: string) => {
        // The host's target is a UTF-16 offset from layout time; clamp it to the node's current
        // length, in case its text has since shrunk (an unclamped offset throws in setStart).
        const caret = msg.caretTo;
        const caretNode = caret ? (dom.instance(caret[0]) ?? selection.focusNode) : null;
        let to = caret && caretNode ? domPoint(caretNode, Math.min(caret[1], nodeLength(caretNode))) : null;
        // Without extending, a selection collapses to its side in the direction of travel.
        const r = selection.live;
        if (!to && !shift && r && !r.collapsed && granularity === "character") {
          to = forward ? [r.endContainer, r.endOffset] : [r.startContainer, r.startOffset];
        }
        to ??= moved([selection.focusNode, selection.focusOffset], forward, granularity, host);
        if (!to) return;
        shift ? selection.extend(...to) : selection.collapse(...to);
      };
      switch (key) {
        case "Backspace":
          return deletion(host, command ? "deleteSoftLineBackward" : alt ? "deleteWordBackward" : "deleteContentBackward"), true;
        case "Delete":
          return deletion(host, alt ? "deleteWordForward" : "deleteContentForward"), true;
        case "Enter":
          if (shift || plainOnly(host)) edit(host, "insertLineBreak", {}, () => insertLineBreak(host));
          else edit(host, "insertParagraph", {}, () => insertParagraph(host));
          return true;
        case "ArrowLeft":
        case "ArrowRight":
          return go(key === "ArrowRight", meta ? LINE : alt ? "word" : "character"), true;
        case "ArrowUp":
        case "ArrowDown":
          return go(key === "ArrowDown", meta ? "documentboundary" : LINE), true;
        case "Home":
        case "End":
          return go(key === "End", LINE), true;
      }
      if (!command) return false;
      switch (key.toLowerCase()) {
        case "a":
          return selection.selectAllChildren(host), true;
        case "z":
          return beforeInput(host, shift ? "historyRedo" : "historyUndo"), true;
        case "y":
          return beforeInput(host, "historyRedo"), true;
        case "b":
          return beforeInput(host, "formatBold"), true;
        case "i":
          return beforeInput(host, "formatItalic"), true;
        case "u":
          return beforeInput(host, "formatUnderline"), true;
        case "c":
          return copy(host, false), true;
        case "x":
          return copy(host, true), true;
        case "v":
          return paste(host), true;
      }
      return false;
    },
  };
}

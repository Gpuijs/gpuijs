import type { EditingNode } from "./editing.ts";

type MutationKind = "childList" | "attributes" | "characterData";

interface MutationRecord {
  type: MutationKind;
  target: EditingNode;
  addedNodes: EditingNode[];
  removedNodes: EditingNode[];
  previousSibling: EditingNode | null;
  nextSibling: EditingNode | null;
  attributeName: string | null;
  attributeNamespace: string | null;
  oldValue: string | null;
}

type Details = () => Partial<Omit<MutationRecord, "target" | "type">>;
type MutationCallback = (records: MutationRecord[], observer: MutationObserver) => void;

const observers = new Set<MutationObserver>();
let delivery = false;
export function hasMutationObservers(): boolean {
  return observers.size > 0;
}

export function recordMutation(type: MutationKind, target: EditingNode, details: Details) {
  for (const o of observers) o._consider(type, target, details);
}
function deliver() {
  delivery = false;
  for (const o of [...observers]) {
    const records = o.takeRecords();
    if (records.length) o._callback(records, o);
  }
}

export class MutationObserver {
  #targets = new Map<EditingNode, MutationObserverInit>();
  #records: MutationRecord[] = [];
  declare readonly _callback: MutationCallback;

  constructor(callback: MutationCallback) {
    if (typeof callback !== "function") throw new TypeError("MutationObserver needs a callback");
    this._callback = callback;
  }
  observe(target: EditingNode, options: MutationObserverInit = {}) {
    const o = { ...options };
    if (o.attributeOldValue || o.attributeFilter) o.attributes ??= true;
    if (o.characterDataOldValue) o.characterData ??= true;
    if (!o.childList && !o.attributes && !o.characterData) throw new TypeError("observe() needs childList, attributes or characterData");
    this.#targets.set(target, o);
    observers.add(this);
  }
  disconnect() {
    this.#targets.clear();
    this.#records = [];
    observers.delete(this);
  }
  takeRecords() {
    const r = this.#records;
    this.#records = [];
    return r;
  }
  _consider(type: MutationKind, target: EditingNode, details: Details) {
    for (let n: EditingNode | null = target; n; n = n.parent) {
      const o = this.#targets.get(n);
      if (!o || (n !== target && !o.subtree) || !o[type]) continue;
      const fields = details();
      if (type === "attributes" && o.attributeFilter && !(fields.attributeName != null && o.attributeFilter.includes(fields.attributeName))) return;
      const keepOld = type === "attributes" ? o.attributeOldValue : type === "characterData" ? o.characterDataOldValue : false;
      this.#records.push({ type, target, addedNodes: [], removedNodes: [], previousSibling: null, nextSibling: null, attributeName: null, attributeNamespace: null, ...fields, oldValue: keepOld ? (fields.oldValue ?? null) : null });
      if (!delivery) {
        delivery = true;
        queueMicrotask(deliver);
      }
      return;
    }
  }
}

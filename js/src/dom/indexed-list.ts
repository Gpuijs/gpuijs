interface IndexedList<T> extends Iterable<T> {
  readonly length: number;
  readonly [index: number]: T;
  item(index: number): T | null;
}

/** A live DOM or CSS collection with indexed access and an item() method. */
export function indexedList<T>(at: (index: number) => T | undefined, length: () => number): IndexedList<T> {
  const list = {
    get length() { return length(); },
    item(index: number) { return at(index >>> 0) ?? null; },
    *[Symbol.iterator]() {
      for (let i = 0; i < length(); i++) {
        const item = at(i);
        if (item !== undefined) yield item;
      }
    },
  };
  return new Proxy(list as IndexedList<T>, {
    get(target, key, receiver) {
      if (typeof key === "string" && /^(?:0|[1-9]\d*)$/.test(key)) return at(Number(key));
      return Reflect.get(target, key, receiver);
    },
  });
}

export function liveNodeList<T>(read: () => readonly T[]) {
  const list = indexedList((index) => read()[index], () => read().length);
  return Object.assign(list, {
    [Symbol.iterator]: () => read().values(),
    values: () => read().values(),
    keys: () => read().keys(),
    entries: () => read().entries(),
    forEach(callback: (value: T, index: number, nodes: IndexedList<T>) => void, thisArg?: unknown) {
      read().forEach((value, index) => callback.call(thisArg, value, index, list));
    },
  });
}

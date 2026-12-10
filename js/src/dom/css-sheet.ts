interface IndexedList<T> extends Iterable<T> {
  readonly length: number;
  readonly [index: number]: T;
  item(index: number): T | null;
}

/** A live CSSOM collection with indexed access and an item() method. */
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

/** Splits a stylesheet into complete top-level rules, including nested at-rule blocks. */
function scanRules(source: string) {
  const rules: { cssText: string }[] = [];
  const brackets: string[] = [];
  let start = 0;
  let quote = "";
  let complete = true;
  const trim = (text: string) => text.replace(/^(?:\s|\/\*[\s\S]*?\*\/)+/, "").trimEnd();
  const append = (end: number) => {
    const cssText = trim(source.slice(start, end));
    if (cssText) rules.push({ cssText });
    start = end;
  };
  for (let i = 0; i < source.length; i++) {
    const char = source[i];
    if (char === "\\") {
      i++;
    } else if (quote) {
      if (char === quote) quote = "";
    } else if (char === '"' || char === "'") {
      quote = char;
    } else if (source.startsWith("/*", i)) {
      const end = source.indexOf("*/", i + 2);
      if (end < 0) {
        complete = false;
        break;
      }
      i = end + 1;
    } else if (char === "{" || char === "(" || char === "[") {
      brackets.push(char === "{" ? "}" : char === "(" ? ")" : "]");
    } else if (char === "}" || char === ")" || char === "]") {
      if (brackets.pop() !== char) complete = false;
      if (!brackets.length && char === "}") append(i + 1);
    } else if (char === ";" && !brackets.length) {
      if (trim(source.slice(start, i)).startsWith("@")) append(i + 1);
      else {
        if (trim(source.slice(start, i))) complete = false;
        start = i + 1;
      }
    }
  }
  return { rules, complete: complete && !quote && !brackets.length && !trim(source.slice(start)) };
}

export function createCSSSheet<Owner>(ownerNode: Owner, changed: () => void) {
  let source = "";
  let rules: { cssText: string }[] | undefined;
  let edited = false;
  let disabled = false;
  const readRules = () => rules ??= scanRules(source).rules;
  const cssRules = indexedList((index) => readRules()[index], () => readRules().length);
  function notifyEdit() {
    edited = true;
    changed();
  }
  const sheet = {
    ownerNode,
    cssRules,
    rules: cssRules,
    get disabled() { return disabled; },
    set disabled(value: boolean) {
      if (disabled === Boolean(value)) return;
      disabled = Boolean(value);
      changed();
    },
    insertRule(rule: string, index = 0) {
      const target = readRules();
      index >>>= 0;
      if (index > target.length) throw new DOMException("Rule index is outside the stylesheet", "IndexSizeError");
      const parsed = scanRules(String(rule));
      if (!parsed.complete || parsed.rules.length !== 1) throw new DOMException("Expected one CSS rule", "SyntaxError");
      target.splice(index, 0, parsed.rules[0]);
      notifyEdit();
      return index;
    },
    deleteRule(index: number) {
      const target = readRules();
      index >>>= 0;
      if (index >= target.length) throw new DOMException("Rule index is outside the stylesheet", "IndexSizeError");
      target.splice(index, 1);
      notifyEdit();
    },
    removeRule(index = 0) { sheet.deleteRule(index); },
  };
  return {
    sheet,
    text(value: string) {
      source = value;
      rules = undefined;
      edited = false;
      changed();
    },
    css: () => edited ? readRules().map((rule) => rule.cssText).join("\n") : source,
  };
}

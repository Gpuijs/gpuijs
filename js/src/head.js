// `document.head` for libraries that inject <style> elements (react-resizable-panels' drag cursor,
// sonner, react-remove-scroll): their CSS reaches the host, after the app's.
const noop = () => {};

export function createHead(send) {
  let styles = new Set();
  let queued = false;
  let version = 0;
  // Edits within one task (insert a rule, remove the old one) reach the host as one update, or
  // sooner when a forced layout needs them (MUI measures a menu as it opens, in its first CSS).
  const flush = () => {
    if (!queued) return;
    queued = false;
    version++;
    send({ t: "styles", sheets: [...styles].map((s) => [s.text, ...s.rules].join("\n")) });
  };
  const changed = () => {
    if (queued) return;
    queued = true;
    queueMicrotask(flush);
  };

  const head = {
    nodeType: 1,
    tagName: "HEAD",
    nodeName: "HEAD",
    appendChild(el) {
      if (el?.tagName === "STYLE") {
        styles.delete(el); // re-appending moves it last
        styles.add(el);
        el.parentNode = head;
        changed();
      }
      return el;
    },
    insertBefore(el) {
      return head.appendChild(el);
    },
    // Earlier sheets lose ties: ApexCharts puts its defaults first so the app's CSS wins.
    prepend(el) {
      if (el?.tagName === "STYLE") {
        styles = new Set([el, ...[...styles].filter((s) => s !== el)]);
        el.parentNode = head;
        changed();
      }
    },
    get children() {
      return [...styles];
    },
    // styled-components looks through these for the last <style> it made.
    get childNodes() {
      return [...styles];
    },
    // Only <style>s are kept, and nothing selects them: unhead looks here for tags a server rendered.
    querySelector: () => null,
    querySelectorAll: () => [],
    contains(el) {
      return el === head || styles.has(el);
    },
    removeChild(el) {
      if (styles.delete(el)) {
        el.parentNode = null;
        changed();
      }
      return el;
    },
  };

  // shortcut: rules added with insertRule follow the element's text whatever their index; fine for
  // libraries that keep a single rule (react-resizable-panels) or only use text.
  function createStyle() {
    const style = {
      nodeType: 1,
      tagName: "STYLE",
      nodeName: "STYLE",
      parentNode: null,
      text: "",
      rules: [],
      get textContent() {
        return style.text;
      },
      set textContent(value) {
        const text = String(value ?? "");
        // CodeMirror's style-mod rewrites its sheet with one more blank line per editor mounted.
        // Newlines can't appear inside CSS tokens, so runs of them mean the same; an update would
        // re-parse every sheet and restyle the page.
        const same = text.replace(/\n+/g, "\n") === style.text.replace(/\n+/g, "\n");
        style.text = text;
        if (style.parentNode && !same) changed();
      },
      get innerHTML() {
        return style.text;
      },
      set innerHTML(value) {
        style.textContent = value;
      },
      appendChild(node) {
        style.textContent = style.text + (node?.data ?? node?.textContent ?? "");
        return node;
      },
      // The element's text is one text node: goober writes its CSS through it; style-loader removes
      // it and appends a new one.
      get firstChild() {
        return style.text ? textNode : null;
      },
      removeChild(node) {
        style.textContent = "";
        return node;
      },
      // goober finds its sheet again as `window._goober`, the global a browser makes for an element id.
      get id() {
        return style._id ?? "";
      },
      set id(value) {
        style._id = value;
        if (value) globalThis[value] ??= style;
      },
      remove() {
        style.parentNode?.removeChild(style);
      },
      setAttribute: noop,
      removeAttribute: noop,
      getAttribute: () => null,
      hasAttribute: () => false,
      // unhead reads the attributes of what's in <head>.
      getAttributeNames: () => [],
      // As in the DOM, a style element has a sheet only while it is in the document.
      get sheet() {
        return style.parentNode ? sheet : null;
      },
    };
    const textNode = {
      get data() {
        return style.text;
      },
      set data(value) {
        style.textContent = value;
      },
    };
    const sheet = {
      get cssRules() {
        return style.rules.map((cssText) => ({ cssText }));
      },
      insertRule(rule, index = 0) {
        style.rules.splice(index, 0, rule);
        changed();
        return index;
      },
      deleteRule(index) {
        style.rules.splice(index, 1);
        changed();
      },
      removeRule(index = 0) {
        sheet.deleteRule(index);
      },
    };
    return style;
  }

  return {
    head,
    createStyle,
    flush,
    // Updates sent so far: the renderer lays out again after one.
    get version() {
      return version;
    },
  };
}

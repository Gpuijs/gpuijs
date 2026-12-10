// A small HTML/SVG markup parser, for SVG files imported as components and for `innerHTML` writes
// (ApexCharts' tooltips, flatpickr's arrows).
// shortcut: whitespace-only text between tags is dropped; fine for widgets, not for prose.

const TOKEN = /<!--[\s\S]*?-->|<[?!][^>]*>|<\/([^\s>]+)\s*>|<([^\s/>]+)((?:[^>"']|"[^"]*"|'[^']*')*?)(\/?)>|([^<]+)/g;
const ATTR = /([^\s=/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?/g;
const VOID = new Set("area base br col embed hr img input link meta source track wbr".split(" "));
const RAW_TEXT = new Set(["script", "style", "iframe", "xmp", "noembed", "noframes"]);
const DECODED_TEXT = new Set(["title", "textarea"]);
const ENTITY: Record<string, string> = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " " };
const decode = (s: string) =>
  s.replace(/&(#x[\da-f]+|#\d+|\w+);/gi, (match, entity: string) => {
    if (entity[0] !== "#") return Object.hasOwn(ENTITY, entity) ? ENTITY[entity] : match;
    const hex = entity[1].toLowerCase() === "x";
    const point = Number.parseInt(entity.slice(hex ? 2 : 1), hex ? 16 : 10);
    if (point === 0 || point > 0x10ffff || (point >= 0xd800 && point <= 0xdfff)) return "\uFFFD";
    return String.fromCodePoint(point);
  });

export function isRawTextElement(tag: string) {
  return RAW_TEXT.has(tag);
}

function textMode(tag: string) {
  if (isRawTextElement(tag)) return "raw";
  if (DECODED_TEXT.has(tag)) return "decoded";
}

/**
 * Markup -> its top-level nodes: text as strings, elements as `[tag, attrs, children]`. `exact` keeps
 * whitespace-only text and comments (`["#comment", {}, [text]]`), as a <template> must: Solid walks it.
 */
export type MarkupElement = [tag: string, attrs: Record<string, string>, children: MarkupNode[]];
export type MarkupNode = string | MarkupElement;

export function parseMarkup(markup: unknown, exact = false, context = ""): MarkupNode[] {
  const source = String(markup);
  const contextMode = textMode(context);
  if (contextMode) return source ? [contextMode === "decoded" ? decode(source) : source] : [];
  const root: MarkupElement = ["", {}, []];
  const open = [root];
  const tokens = new RegExp(TOKEN);
  for (let match = tokens.exec(source); match; match = tokens.exec(source)) {
    const [token, close, tag, attrs, selfClosing, text] = match;
    if (text !== undefined) {
      if (exact || text.trim()) open[open.length - 1][2].push(decode(text));
    } else if (exact && token.startsWith("<!") && !/^<!doctype/i.test(token)) {
      // `<!>` (Solid's insertion marker) is an empty comment, as browsers parse it.
      open[open.length - 1][2].push(["#comment", {}, [token.startsWith("<!--") ? token.slice(4, -3) : token.slice(2, -1)]]);
    } else if (tag) {
      const out: Record<string, string> = {};
      for (const [, name, dq, sq, bare] of attrs.matchAll(ATTR)) out[name] = decode(dq ?? sq ?? bare ?? "");
      const el: MarkupElement = [tag, out, []];
      open[open.length - 1][2].push(el);
      const lower = tag.toLowerCase();
      if (selfClosing || VOID.has(lower)) continue;
      const mode = textMode(lower);
      if (!mode || open.some(([ancestor]) => ancestor.toLowerCase() === "svg")) {
        open.push(el);
        continue;
      }
      // Tag-like text only ends these elements when it matches the element's closing tag.
      const endTag = new RegExp(`</${lower}(?=[\\t\\n\\f\\r />])[^>]*>`, "gi");
      endTag.lastIndex = tokens.lastIndex;
      const end = endTag.exec(source);
      let content = source.slice(tokens.lastIndex, end?.index ?? source.length);
      if (lower === "textarea") content = content.replace(/^\r?\n/, "");
      if (content) el[2].push(mode === "decoded" ? decode(content) : content);
      tokens.lastIndex = end ? endTag.lastIndex : source.length;
    } else if (close) {
      // Close up to the matching element, so a stray end tag can't unbalance the rest.
      const at = open.findLastIndex((el, i) => i > 0 && el[0].toLowerCase() === close.toLowerCase());
      if (at > 0) open.length = at;
    }
  }
  return root[2];
}

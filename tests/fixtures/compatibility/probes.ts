import { equal, requireMethod, untilFrame, type Probe } from "./diagnostics.ts";

export interface Fixtures {
  idTarget: HTMLElement;
  form: HTMLFormElement;
  filter: HTMLInputElement;
  hitTarget: HTMLButtonElement;
  scroller: HTMLElement;
  dialog: HTMLDialogElement;
}

export function probes({ idTarget, form, filter, hitTarget, scroller, dialog }: Fixtures): Probe[] {
  return [
    { name: "DOM · Literal ID lookup", run() {
      equal(document.getElementById(idTarget.id) === idTarget, true);
      equal(document.getElementById("unknown-incident"), null);
    } },
    { name: "DOM · Name lookup uses literal values and stays live", run() {
      const root = document.createElement("div");
      const first = document.createElement("input");
      const second = document.createElement("input");
      const name = 'filter:"name"\\native';
      first.name = name;
      second.name = "different";
      root.append(first, second);
      document.body.append(root);
      try {
        const matches = document.getElementsByName(name);
        equal(matches.length, 1);
        equal(matches[0] === first, true);
        second.name = name;
        equal(matches.length, 2);
        equal([...matches.values()].at(-1) === second, true);
        first.remove();
        equal(matches.item(0) === second, true);
        equal(matches.item(1) === null, true);
      } finally {
        root.remove();
      }
    } },
    { name: "DOM · Enumerate and remove attributes", run() {
      const ticket = document.createElement("article");
      requireMethod(ticket, "getAttributeNames", "Element.getAttributeNames");
      requireMethod(ticket, "hasAttributes", "Element.hasAttributes");
      equal(ticket.hasAttributes(), false);
      ticket.setAttribute("data-state", "open");
      ticket.className = "ticket";
      ticket.toggleAttribute("hidden", true);
      equal(ticket.getAttributeNames().sort(), ["class", "data-state", "hidden"]);
      ticket.removeAttribute("data-state");
      equal(ticket.getAttributeNames().sort(), ["class", "hidden"]);
      ticket.style.width = "20px";
      equal(ticket.getAttributeNames().includes("style"), true);
      equal(ticket.getAttribute("style")?.includes("20px"), true);
    } },
    { name: "DOM · Class tokens stay live and preserve order", run() {
      const item = document.createElement("div");
      item.className = "  alpha  beta gamma ";
      const classes = item.classList;
      equal(classes instanceof DOMTokenList, true);
      equal(classes.value, item.className);
      equal(classes[1], "beta");
      equal(classes.replace("beta", "delta"), true);
      equal([...classes], ["alpha", "delta", "gamma"]);
      equal(classes.replace("alpha", "gamma"), true);
      equal([...classes], ["gamma", "delta"]);
      classes.value = "star\u00a0ship ready";
      equal([...classes.entries()], [[0, "star\u00a0ship"], [1, "ready"]]);
      equal(item.matches(".star\u00a0ship"), true);
      let exception = "";
      try { classes.add("new", "two words"); } catch (error) {
        exception = (error as Error).name;
      }
      equal(exception, "InvalidCharacterError");
      equal(item.getAttribute("class"), "star\u00a0ship ready");
      equal(classes.contains("new"), false);
    } },
    { name: "DOM · Filter and traverse text nodes", run() {
      const note = document.createElement("p");
      note.append("A");
      const marked = document.createElement("mark");
      marked.append("B");
      note.append(marked, document.createComment("editor anchor"), "C");
      const mask = NodeFilter.SHOW_TEXT;
      equal(mask, 4);
      const seen: number[] = [];
      const walker = document.createTreeWalker(note, mask, {
        acceptNode(node) {
          seen.push(node.nodeType);
          return node.textContent === "B" ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT;
        },
      });
      equal(walker.nextNode()?.textContent, "A");
      note.append("D");
      equal(walker.nextNode()?.textContent, "C");
      equal(walker.nextNode()?.textContent, "D");
      equal(walker.nextNode(), null);
      equal(walker.currentNode.textContent, "D");
      equal(seen, [3, 3, 3, 3]);
      equal(document.createTreeWalker(note, NodeFilter.SHOW_COMMENT).nextNode()?.nodeValue, "editor anchor");
    } },
    { name: "DOM · TreeWalker navigation through skipped nodes", run() {
      const root = document.createElement("article");
      root.innerHTML = '<section><p id="first">One</p><aside><p id="rejected">Two</p></aside></section><p id="last">Three</p>';
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, (node) => {
        if ((node as Element).matches("aside")) return NodeFilter.FILTER_REJECT;
        return (node as Element).matches("p") ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP;
      });
      requireMethod(walker, "firstChild", "TreeWalker.firstChild");
      requireMethod(walker, "previousNode", "TreeWalker.previousNode");
      equal((walker.firstChild() as Element)?.id, "first");
      equal((walker.nextSibling() as Element)?.id, "last");
      equal((walker.previousNode() as Element)?.id, "first");
      equal(walker.parentNode(), null);
      equal((walker.currentNode as Element).id, "first");
      walker.currentNode = root;
      equal((walker.lastChild() as Element)?.id, "last");
      equal((walker.previousSibling() as Element)?.id, "first");
    } },
    { name: "DOM · Mutation observer delivery", async run() {
      const note = document.createElement("aside");
      const records: string[] = [];
      const observer = new MutationObserver((events) => records.push(...events.map((e) => e.type)));
      observer.observe(note, { childList: true, attributes: true });
      try {
        note.append(document.createElement("mark"));
        note.setAttribute("data-state", "open");
        await Promise.resolve();
        equal(records, ["childList", "attributes"]);
      } finally {
        observer.disconnect();
      }
    } },
    { name: "Events · Click capture and bubbling", run() {
      const order: string[] = [];
      const capture = () => order.push("capture");
      const bubble = () => order.push("bubble");
      const target = () => order.push("target");
      document.addEventListener("click", capture, true);
      document.addEventListener("click", bubble);
      filter.addEventListener("click", target);
      try {
        filter.click();
        equal(order, ["capture", "target", "bubble"]);
      } finally {
        document.removeEventListener("click", capture, true);
        document.removeEventListener("click", bubble);
        filter.removeEventListener("click", target);
      }
    } },
    { name: "Layout · Detect the button at a point", run() {
      const rect = hitTarget.getBoundingClientRect();
      equal(rect.width > 0 && rect.height > 0, true);
      equal(hitTarget.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2)), true);
    } },
    { name: "Layout · Offset geometry uses the positioned ancestor's padding edge", async run(signal) {
      const style = document.createElement("style");
      style.textContent = ".compat-offset-parent { position: relative; overflow: auto; width: 220px; height: 65px; border: 4px solid; padding: 7px; } .compat-offset-hidden { display: none; }";
      document.head.appendChild(style);
      const outer = document.createElement("section");
      outer.className = "compat-offset-parent";
      outer.innerHTML = '<div style="padding: 8px"><div style="height: 100px"></div><button type="button">Measure</button></div>';
      document.body.append(outer);
      try {
        const button = outer.querySelector("button")!;
        const inner = button.getBoundingClientRect();
        const box = outer.getBoundingClientRect();
        equal(button.offsetParent === outer, true);
        equal(button.offsetTop, Math.round(inner.top - box.top - outer.clientTop));
        equal(button.offsetLeft, Math.round(inner.left - box.left - outer.clientLeft));
        const original = [button.offsetTop, button.offsetLeft];
        outer.scrollTop = 20;
        while (button.getBoundingClientRect().top >= inner.top) await untilFrame(signal);
        equal([button.offsetTop, button.offsetLeft], original);
        outer.classList.add("compat-offset-hidden");
        equal(getComputedStyle(outer).display, "none");
        equal(button.offsetParent === null, true);
        equal([button.offsetTop, button.offsetLeft], [0, 0]);
        outer.className = "";
        equal(button.offsetParent === document.body, true);
      } finally {
        outer.remove();
        style.remove();
      }
    } },
    { name: "Layout · Fixed offsets detect transformed containing blocks", run() {
      const outer = document.createElement("section");
      outer.innerHTML = '<button type="button" style="position: fixed; left: 19px; top: 17px">Fixed</button>';
      document.body.append(outer);
      try {
        const button = outer.querySelector("button")!;
        equal(button.offsetParent === null, true);
        equal([button.offsetLeft, button.offsetTop], [19, 17]);
        outer.style.transform = "translateX(10px)";
        equal(button.offsetParent === outer, true);
        equal([button.offsetLeft, button.offsetTop], [19, 17]);
        equal(document.body.offsetParent === null, true);
        equal(document.documentElement.offsetParent === null, true);
      } finally {
        outer.remove();
      }
    } },
    { name: "Layout · Hit testing excludes the edge outside the viewport", run() {
      equal(document.elementFromPoint(innerWidth, 1) === null, true);
      equal(document.elementFromPoint(1, innerHeight) === null, true);
    } },
    { name: "Layout · Native hit stack includes overlapping elements", run() {
      requireMethod(document, "elementsFromPoint", "Document.elementsFromPoint");
      const stack = document.createElement("div");
      stack.style.cssText = "position:absolute;left:40px;top:80px;width:30px;height:30px;z-index:20";
      stack.innerHTML = '<div id="hit-bottom" style="position:absolute;inset:0"></div><div id="hit-top" style="position:absolute;inset:0"></div><div id="hit-pass" style="position:absolute;inset:0;pointer-events:none"></div>';
      document.body.append(stack);
      try {
        const box = stack.getBoundingClientRect();
        const hits = document.elementsFromPoint(box.x + 10, box.y + 10);
        equal(hits.slice(0, 3).map((element) => element.id), ["hit-top", "hit-bottom", ""]);
        equal(hits[2] === stack, true);
        equal(hits.at(-1) === document.documentElement, true);
        equal(document.elementsFromPoint(-1, box.y), []);
      } finally {
        stack.remove();
      }
    } },
    { name: "Layout · A generated box hit resolves to its owning element", run() {
      const style = document.createElement("style");
      style.textContent = '#compat-pseudo-hit::before { content: "label"; position: absolute; inset: 0; }';
      document.head.appendChild(style);
      const owner = document.createElement("div");
      owner.id = "compat-pseudo-hit";
      owner.style.cssText = "position:absolute;left:40px;top:80px;width:30px;height:30px;z-index:20";
      document.body.append(owner);
      try {
        const box = owner.getBoundingClientRect();
        equal(document.elementFromPoint(box.x + 10, box.y + 10)?.id, owner.id);
        equal(document.elementsFromPoint(box.x + 10, box.y + 10).filter((node) => node === owner).length, 1);
      } finally {
        owner.remove();
        style.remove();
      }
    } },
    { name: "Layout · Programmatic nested scrolling", async run(signal) {
      const before = scroller.scrollTop;
      try {
        scroller.scrollTop = 0;
        while (scroller.scrollTop !== 0) await untilFrame(signal);
        scroller.scrollBy({ top: 55 });
        while (scroller.scrollTop === 0) await untilFrame(signal);
        equal(scroller.scrollTop, 55);
      } finally {
        scroller.scrollTop = before;
      }
    } },
    { name: "Layout · ResizeObserver distinguishes content and border boxes", async run(signal) {
      const observations: ResizeObserverEntry[] = [];
      const borderObservations: ResizeObserverEntry[] = [];
      const observer = new ResizeObserver(([entry]) => { observations.push(entry); });
      const borderObserver = new ResizeObserver(([entry]) => { borderObservations.push(entry); });
      observer.observe(scroller);
      borderObserver.observe(scroller, { box: "border-box" });
      try {
        while (!observations.length || !borderObservations.length) await untilFrame(signal);
        const first = observations[0];
        equal(first.contentRect.width, first.borderBoxSize[0].inlineSize - 2);
        equal(first.contentRect.x, 0);
        scroller.style.paddingLeft = "12px";
        scroller.style.paddingTop = "6px";
        while (observations.length < 2) await untilFrame(signal);
        const second = observations[1];
        equal(second.borderBoxSize[0], first.borderBoxSize[0]);
        equal(second.contentRect.x, 12);
        equal(second.contentRect.y, 6);
        equal(second.contentRect.width, first.contentRect.width - 12);
        equal(second.contentRect.height, first.contentRect.height - 6);
        equal(borderObservations.length, 1);
      } finally {
        observer.disconnect();
        borderObserver.disconnect();
        scroller.style.removeProperty("padding-left");
        scroller.style.removeProperty("padding-top");
      }
    } },
    { name: "Layout · Device pixel ratio matches the native surface", async run(signal) {
      let entry: ResizeObserverEntry | undefined;
      const observer = new ResizeObserver(([sample]) => { entry = sample; });
      observer.observe(scroller);
      try {
        while (!entry) await untilFrame(signal);
        const device = entry.devicePixelContentBoxSize[0].inlineSize;
        const css = entry.contentRect.width;
        const ratio = devicePixelRatio;
        if (Math.abs(Math.round(css * ratio) - device) > 1) {
          throw new Error(`Native surface reports ${device} device pixels for ${css} CSS pixels, window reports a scale of ${ratio}`);
        }
        equal(matchMedia(`(resolution: ${devicePixelRatio}dppx)`).matches, true);
        equal(matchMedia(`(min-resolution: ${devicePixelRatio * 96}dpi)`).matches, true);
        equal(matchMedia(`(resolution > ${devicePixelRatio}dppx)`).matches, false);
      } finally {
        observer.disconnect();
      }
    } },
    { name: "CSS · Responsive width, height and query lists", run() {
      const width = innerWidth;
      const height = innerHeight;
      equal(matchMedia(`screen and (min-width: ${width - 1}px) and (min-height: ${height - 1}px)`).matches, true);
      equal(matchMedia(`(max-width: ${width - 1}px), (height: ${height}px)`).matches, true);
      equal(matchMedia(`(min-width: ${width + 1}px)`).matches, false);
      equal(matchMedia(`(width >= ${width}px)`).matches, true);
    } },
    { name: "CSS · MediaQueryList standard event interface", run() {
      const query = matchMedia("(hover: hover)");
      requireMethod(query, "dispatchEvent", "MediaQueryList.dispatchEvent");
      let seen: Event | undefined;
      query.onchange = (event) => { seen = event; };
      const change = new MediaQueryListEvent("change", { media: query.media, matches: true });
      query.dispatchEvent(change);
      equal(seen === change, true);
      query.onchange = null;
    } },
    { name: "CSS · Read computed display, overflow and custom properties", run() {
      const style = getComputedStyle(scroller);
      equal(style.getPropertyValue("display"), "block");
      equal(style.getPropertyValue("overflow-y"), "auto");
      equal(style.getPropertyValue("position"), "relative");
      equal(style.getPropertyValue("--row-height").trim(), "42px");
      equal(style.getPropertyValue("--row-size").trim(), "42px");
      equal(getComputedStyle(idTarget).getPropertyValue("--row-height").trim(), "42px");
      scroller.style.overflowY = "scroll";
      try {
        equal(getComputedStyle(scroller).overflowY, "scroll");
      } finally {
        scroller.style.removeProperty("overflow-y");
      }
    } },
    { name: "CSS · Escape selector identifiers", run() {
      equal(CSS.escape("-"), "\\-");
      equal(CSS.escape("m\u0000ñ\u001f"), "m�ñ\\1f ");
      equal(CSS.escape("2.queue"), "\\32 \\.queue");
      const row = document.createElement("div");
      row.innerHTML = '<span id="2.queue">Match</span>';
      equal(row.querySelector("#" + CSS.escape("2.queue"))?.textContent, "Match");
    } },
    { name: "CSS · CSS.supports validates declarations and conditions", run() {
      equal(CSS.supports("display", "grid"), true);
      equal(CSS.supports("display", "unsupported-grid"), false);
      equal(CSS.supports("not-a-property", "inherit"), false);
      equal(CSS.supports("width", "inherit"), true);
      equal(CSS.supports("width", "var(--size)"), true);
      equal(CSS.supports("width", "var(invalid)"), false);
      equal(CSS.supports("--size", "12px"), true);
      equal(CSS.supports("display: grid"), true);
      equal(CSS.supports("(display: grid) and (not-a-property: enabled)"), false);
      equal(CSS.supports("not (display: unsupported-grid)"), true);
      equal(CSS.supports("selector(.card:has(> .label))"), true);
      equal(CSS.supports("selector(.card, .label)"), false);
      equal(CSS.supports("selector(.card:gpuijs-unknown)"), false);
      const style = document.createElement("style");
      style.textContent = "@supports (display: grid) { #incident-list { --support-probe: passed; } } @supports (display: grid) and (not-a-property: enabled) { #incident-list { --support-probe: failed; } }";
      document.head.append(style);
      try {
        equal(getComputedStyle(scroller).getPropertyValue("--support-probe").trim(), "passed");
      } finally {
        style.remove();
      }
    } },
    { name: "CSS · Stylesheet list tracks attachment and removal", run() {
      const styles = document.styleSheets;
      const before = styles.length;
      const local = document.createElement("style");
      document.head.appendChild(local);
      try {
        equal(styles.length, before + 1);
        equal(styles.item(before) === local.sheet, true);
        equal(local.sheet?.ownerNode === local, true);
      } finally {
        local.remove();
      }
      equal(styles.length, before);
    } },
    { name: "CSS · Indexed CSSOM edits affect the native cascade", run() {
      const local = document.createElement("style");
      local.textContent = '#incident-list { --compat-order: original; } @media (min-width: 1px) { #incident-list { --compat-braces: "}"; } }';
      document.head.appendChild(local);
      try {
        const sheet = local.sheet!;
        const rules = sheet.cssRules;
        equal(rules.length, 2);
        sheet.insertRule("#incident-list { --compat-order: inserted; }", 0);
        equal(rules.length, 3);
        equal(getComputedStyle(scroller).getPropertyValue("--compat-order").trim(), "original");
        sheet.deleteRule(1);
        equal(getComputedStyle(scroller).getPropertyValue("--compat-order").trim(), "inserted");
        sheet.disabled = true;
        equal(getComputedStyle(scroller).getPropertyValue("--compat-order"), "");
        sheet.disabled = false;
        equal(getComputedStyle(scroller).getPropertyValue("--compat-order").trim(), "inserted");
        local.media = "print";
        equal(getComputedStyle(scroller).getPropertyValue("--compat-order"), "");
        local.removeAttribute("media");
        equal(getComputedStyle(scroller).getPropertyValue("--compat-order").trim(), "inserted");
        let badIndex = false;
        try { sheet.deleteRule(rules.length); } catch (error) {
          badIndex = error instanceof DOMException && error.name === "IndexSizeError";
        }
        equal(badIndex, true);
        let malformed = false;
        try { sheet.insertRule("a {} b {}", 0); } catch (error) {
          malformed = error instanceof DOMException && error.name === "SyntaxError";
        }
        equal(malformed, true);
        local.textContent = "";
        equal(rules.length, 0);
      } finally {
        local.remove();
      }
    } },
    { name: "CSS · Inserting style before an existing node preserves sheet order", run() {
      const first = document.createElement("style");
      const last = document.createElement("style");
      first.textContent = "#incident-list { --compat-sheet: first; }";
      last.textContent = "#incident-list { --compat-sheet: last; }";
      document.head.appendChild(last);
      document.head.insertBefore(first, last);
      try {
        equal(getComputedStyle(scroller).getPropertyValue("--compat-sheet").trim(), "last");
      } finally {
        first.remove();
        last.remove();
      }
    } },
    { name: "Forms · Serialize a named input", run() {
      const previous = filter.value;
      try {
        filter.value = "renderer";
        equal(new FormData(form).get(filter.name), "renderer");
      } finally {
        filter.value = previous;
      }
    } },
    { name: "Forms · FormData uses associated controls in document order", run() {
      const sample = document.createElement("section");
      sample.innerHTML = `
        <input form="compat-form" name="item" value="before">
        <form id="compat-form">
          <input name="item" value="inside">
          <input name="item" form="elsewhere" value="excluded">
          <fieldset disabled><legend><input name="item" value="legend"></legend><input name="item" value="disabled"></fieldset>
          <input name="enabled" type="checkbox" checked>
        </form>
        <input form="compat-form" name="item" value="after">`;
      document.body.append(sample);
      try {
        const form = sample.querySelector("form")!;
        const data = new FormData(form);
        equal(data.getAll("item"), ["before", "inside", "legend", "after"]);
        equal(data.get("enabled"), "on");
      } finally {
        sample.remove();
      }
    } },
    { name: "Forms · FormData includes the submitter and emits formdata", run() {
      const sample = document.createElement("form");
      sample.innerHTML = '<button name="action" value="save">Save</button><button name="action" value="cancel">Cancel</button>';
      const save = sample.querySelector<HTMLButtonElement>("button")!;
      let heard: FormData | undefined;
      sample.addEventListener("formdata", (event) => {
        heard = (event as FormDataEvent).formData;
        heard.append("source", "listener");
      });
      const result = new FormData(sample, save);
      equal(result.getAll("action"), ["save"]);
      equal(result.get("source"), "listener");
      equal(heard === result, true);
      const outside = document.createElement("button");
      let belongsToForm = false;
      try { new FormData(sample, outside); } catch (error) {
        belongsToForm = error instanceof DOMException && error.name === "NotFoundError";
      }
      equal(belongsToForm, true);
    } },
    { name: "Forms · FormData serializes selected, enabled options", run() {
      const sample = document.createElement("form");
      sample.innerHTML = '<select name="tags" multiple><option selected value="original">One</option><option value="unchecked">Two</option><optgroup disabled><option selected value="disabled">Three</option></optgroup><option selected> Four </option></select>';
      sample.querySelector("option")!.value = "updated";
      equal(new FormData(sample).getAll("tags"), ["updated", "Four"]);
    } },
    { name: "Forms · Preserve the selected text", run() {
      const previous = filter.value;
      try {
        filter.value = "rendering";
        filter.setSelectionRange(1, 4);
        equal(filter.value.slice(filter.selectionStart ?? 0, filter.selectionEnd ?? 0), "end");
      } finally {
        filter.value = previous;
      }
    } },
    { name: "Overlays · Open and close a modal dialog", run() {
      requireMethod(dialog, "showModal", "HTMLDialogElement.showModal");
      dialog.showModal();
      try {
        equal(dialog.open, true);
      } finally {
        dialog.close();
      }
      equal(dialog.open, false);
    } },
    { name: "Storage · Round-trip session data", run() {
      const key = "gpuijs-compatibility-lab";
      sessionStorage.setItem(key, "renderer");
      try {
        equal(sessionStorage.getItem(key), "renderer");
      } finally {
        sessionStorage.removeItem(key);
      }
    } },
  ];
}

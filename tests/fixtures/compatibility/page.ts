import { runProbes, type Report } from "./diagnostics.ts";
import { probes } from "./probes.ts";

interface RunOptions {
  extraProbes?: ReturnType<typeof probes>;
  match?: string;
  onStart?: (name: string) => void;
}

export function mountLab() {
  const root = document.createElement("main");
  root.className = "lab";
  root.innerHTML = `
    <header><div><h1>GPUiJS compatibility lab</h1><p>Native checks for the DOM, CSS and interactions.</p></div>
      <button id="run-checks" type="button">Run checks</button></header>
    <div class="layout">
      <section class="panel" aria-labelledby="queue-title">
        <h2 id="queue-title">Incident queue</h2>
        <form id="filter-form">
          <label for="queue-filter">Filter incidents</label>
          <div class="filter"><input id="queue-filter" name="filter" placeholder="Search by title">
            <button id="new-incident" type="button">New incident</button></div>
        </form>
        <div id="incident-list" tabindex="0"></div>
      </section>
      <section class="panel" aria-labelledby="report-title">
        <h2 id="report-title">Compatibility report</h2>
        <p id="summary" role="status">Ready to run</p>
        <ol id="results"></ol>
      </section>
    </div>
    <dialog id="incident-dialog"><h2>New incident</h2><label>Title <input id="incident-title"></label>
      <button id="save-incident" type="button">Add to queue</button>
      <button id="cancel-incident" type="button">Cancel</button></dialog>
  `;
  document.body.append(root);
  const find = <T extends HTMLElement>(id: string) => root.querySelector<T>("#" + id)!;
  const form = find<HTMLFormElement>("filter-form");
  const filter = find<HTMLInputElement>("queue-filter");
  const hitTarget = find<HTMLButtonElement>("new-incident");
  const scroller = find("incident-list");
  const dialog = find<HTMLDialogElement>("incident-dialog");
  const title = find<HTMLInputElement>("incident-title");
  const results = find("results");
  const summary = find("summary");
  const runButton = find<HTMLButtonElement>("run-checks");
  const idTarget = document.createElement("article");
  idTarget.id = 'incident:"layout"\\native';
  idTarget.textContent = "Review renderer layout";
  scroller.append(idTarget);
  for (const name of [
    "Verify filter field", "Check panel overflow", "Review scroll updates", "Test incident dialog",
    "Measure the report panel", "Verify selector ordering", "Record a native resize",
  ]) {
    const row = document.createElement("article");
    row.textContent = name;
    scroller.append(row);
  }
  const applyFilter = () => {
    const query = filter.value.trim().toLowerCase();
    for (const row of Array.from(scroller.children) as HTMLElement[]) {
      row.hidden = !row.textContent?.toLowerCase().includes(query);
    }
  };
  filter.addEventListener("input", applyFilter);
  form.addEventListener("submit", (event) => { event.preventDefault(); applyFilter(); });
  hitTarget.addEventListener("click", () => dialog.showModal());
  find("cancel-incident").addEventListener("click", () => dialog.close());
  find("save-incident").addEventListener("click", () => {
    if (!title.value.trim()) return;
    const row = document.createElement("article");
    row.textContent = title.value.trim();
    scroller.append(row);
    title.value = "";
    dialog.close();
    applyFilter();
  });

  async function run({ extraProbes = [], match = "", onStart }: RunOptions = {}): Promise<Report> {
    runButton.disabled = true;
    results.replaceChildren();
    document.documentElement.getBoundingClientRect();
    const viewport = { width: innerWidth, height: innerHeight };
    summary.textContent = `Running at ${viewport.width} × ${viewport.height}`;
    const errors: string[] = [];
    const onError = (event: ErrorEvent) => errors.push(event.error?.stack ?? event.message);
    const onRejection = (event: PromiseRejectionEvent) => errors.push(event.reason?.stack ?? String(event.reason));
    window.addEventListener("error", onError);
    window.addEventListener("unhandledrejection", onRejection);
    try {
      const cases = [...probes({ idTarget, form, filter, hitTarget, scroller, dialog }), ...extraProbes]
        .filter((probe) => probe.name.toLowerCase().includes(match.toLowerCase()));
      const report = await runProbes(cases, (result) => {
        const row = document.createElement("li");
        row.dataset.status = result.status;
        row.textContent = `${result.name} · ${result.status} · ${result.ms} ms`;
        if (result.detail) {
          const detail = document.createElement("p");
          detail.textContent = result.detail;
          row.append(detail);
        }
        results.append(row);
      }, onStart);
      summary.textContent = `${report.filter((r) => r.status === "passed").length}/${report.length} passed at ${viewport.width} × ${viewport.height}`;
      return { viewport, results: report, errors };
    } finally {
      window.removeEventListener("error", onError);
      window.removeEventListener("unhandledrejection", onRejection);
      runButton.disabled = false;
    }
  }
  runButton.addEventListener("click", () => { void run(); });
  return { run };
}

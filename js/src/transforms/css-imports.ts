import path from "node:path";

/**
 * The stylesheets JS imports (`import "./x.css"`), from a Bun.build metafile, in the order a browser
 * applies them: depth-first through each module's imports, as ES modules evaluate.
 */
type MetafileInputs = Record<string, { imports?: readonly { path: string }[] }>;

export function importedCss(inputs: MetafileInputs, entry: string) {
  const css: string[] = [];
  const seen = new Set();
  const visit = (file: string) => {
    if (seen.has(file)) return;
    seen.add(file);
    if (file.endsWith(".css")) css.push(path.resolve(file));
    else for (const i of inputs[file]?.imports ?? []) visit(i.path);
  };
  visit(path.relative(process.cwd(), entry));
  return css;
}

/** The files a stylesheet `@import`s directly, resolved like a bundler does. */
export function cssImportsOf(file: string, text: string) {
  const dir = path.dirname(file);
  const out = new Set<string>();
  for (const [, spec] of text.matchAll(/@import\s+["']([^"']+)["']/g)) {
    if (spec.startsWith(".")) out.add(path.resolve(dir, spec));
    else {
      try {
        out.add(Bun.resolveSync(spec, dir));
      } catch {}
    }
  }
  return out;
}

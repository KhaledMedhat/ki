// Inlines assets/icons/*.svg into design/<name>.src.html -> design/<name>.html
// Run: node design/build-spec.mjs [name]   (default: ki-ui)
import { readFileSync, writeFileSync } from "node:fs";

const name = process.argv[2] ?? "ki-ui";
const dir = new URL(".", import.meta.url);
const src = readFileSync(new URL(`${name}.src.html`, dir), "utf8");
const out = src.replace(/\{\{([a-z-]+)\}\}/g, (_, icon) =>
  readFileSync(new URL(`../assets/icons/${icon}.svg`, dir), "utf8")
    .replace(/<svg[^>]*>/s, '<svg class="i" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">')
    .replace(/\s*\n\s*/g, ""),
);
writeFileSync(new URL(`${name}.html`, dir), out);
console.log(`wrote design/${name}.html`);

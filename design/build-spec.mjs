// Inlines assets/icons/*.svg into design/ki-ui.src.html -> design/ki-ui.html
// Run: node design/build-spec.mjs
import { readFileSync, writeFileSync } from "node:fs";

const dir = new URL(".", import.meta.url);
const src = readFileSync(new URL("ki-ui.src.html", dir), "utf8");
const out = src.replace(/\{\{([a-z-]+)\}\}/g, (_, name) =>
  readFileSync(new URL(`../assets/icons/${name}.svg`, dir), "utf8")
    .replace(/<svg[^>]*>/s, '<svg class="i" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">')
    .replace(/\s*\n\s*/g, ""),
);
writeFileSync(new URL("ki-ui.html", dir), out);
console.log("wrote design/ki-ui.html");

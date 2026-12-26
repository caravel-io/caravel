// Turns ../docs/src, which is plain Markdown, into what Starlight expects:
//   - the first heading becomes the page title;
//   - links to .md files become links to pages;
//   - `lua` blocks are highlighted as Luau;
//   - SUMMARY.md becomes the sidebar.
// The result goes to src/content/docs, which is not committed.
import { mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, posix } from "node:path";
import { fileURLToPath } from "node:url";

const source = fileURLToPath(new URL("../docs/src", import.meta.url));
const output = fileURLToPath(new URL("./src/content/docs", import.meta.url));
const HOME = "introduction";

/** "guide/lua.md" -> "guide/lua"; the introduction is the home page. */
const slug = (file) => {
  const name = file.replace(/\.md$/, "");
  return name === HOME ? "index" : name;
};

function convert(file, base) {
  const text = readFileSync(join(source, file), "utf8");
  const title = text.match(/^# (.+)$/m)?.[1];
  if (!title) throw new Error(`docs/src/${file} has no "# Title"`);
  const link = (_, target, anchor = "") => {
    const page = slug(posix.join(posix.dirname(file), target));
    return `](${base}/${page === "index" ? "" : `${page}/`}${anchor})`;
  };
  const body = text
    .replace(/^# .+\n/m, "")
    .replace(/^(\s*)```lua(,ignore)?$/gm, "$1```luau")
    .replace(/\]\((?!\w+:)([^)#\s]+\.md)(#[^)]*)?\)/g, link);
  return `---\ntitle: ${JSON.stringify(title.replaceAll("`", ""))}\n---\n${body}`;
}

function write(base) {
  rmSync(output, { recursive: true, force: true });
  for (const file of readdirSync(source, { recursive: true })) {
    if (!file.endsWith(".md") || file === "SUMMARY.md") continue;
    const to = join(output, `${slug(file)}.md`);
    mkdirSync(dirname(to), { recursive: true });
    writeFileSync(to, convert(file, base));
  }
}

/** Astro integration: convert the pages, and again when one changes under `astro dev`. */
export const book = (base) => ({
  name: "caravel-book",
  hooks: {
    "astro:config:setup": ({ addWatchFile }) => {
      write(base);
      addWatchFile(join(source, "SUMMARY.md"));
    },
    "astro:server:setup": ({ server }) => {
      server.watcher.add(source);
      server.watcher.on("all", (_, path) => {
        if (path.startsWith(source) && path.endsWith(".md")) write(base);
      });
    },
  },
});

/** SUMMARY.md: "# Heading" starts a group, "- [Label](file.md)" is a page in it. */
export function sidebar() {
  const groups = [];
  for (const line of readFileSync(join(source, "SUMMARY.md"), "utf8").split("\n")) {
    const heading = line.match(/^# (.+)/)?.[1];
    const [, label, file] = line.match(/^\s*(?:- )?\[(.+)\]\((.+)\)/) ?? [];
    if (heading && heading !== "Summary") groups.push({ label: heading, items: [] });
    else if (file && slug(file) === "index") groups.push({ label, link: "/" });
    else if (file) groups.at(-1).items.push({ label, slug: slug(file) });
  }
  return groups;
}

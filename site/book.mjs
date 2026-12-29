// Turns ../docs/src, which is plain Markdown, into what Starlight expects:
//   - the first heading becomes the page title;
//   - links to .md files become links to pages;
//   - `lua` blocks are highlighted as Luau;
//   - SUMMARY.md becomes the sidebar.
// The result goes to src/content/docs, which is not committed. DOCS_SOURCE names another folder than ../docs/src; see build-all.mjs.
import { mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, posix } from "node:path";
import { fileURLToPath } from "node:url";

const source = process.env.DOCS_SOURCE ?? fileURLToPath(new URL("../docs/src", import.meta.url));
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

const files = (folder) =>
  readdirSync(folder, { recursive: true }).filter((file) => file.endsWith(".md") && file !== "SUMMARY.md");

/** The slugs of all pages of a book. */
export const pages = (folder) => files(folder).map(slug);

function write(base) {
  rmSync(output, { recursive: true, force: true });
  for (const file of files(source)) {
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

const icons = { Caravel: "laptop", "Caravel server": "seti:db" };

/** Groups that are open from the start, beside the first of each topic. */
const OPEN = ["The complete Caravel guide"];

/**
 * SUMMARY.md: "# Heading" starts a topic, which has a sidebar of its own, "## Heading" a group, "### Heading" a
 * group in that one, and "- [Label](file.md)" is a page. All groups are collapsed but the first of a topic, and those for
 * whoever is new. Starlight opens the one with the current page.
 */
export function topics() {
  const topics = [];
  // The lists that a page or a group can go in, by level: the topic, its group, the group in that one.
  let open = [];
  for (const line of readFileSync(join(source, "SUMMARY.md"), "utf8").split("\n")) {
    const [, marks, heading] = line.match(/^(#+) (.+)/) ?? [];
    const [, label, file] = line.match(/^\s*(?:- )?\[(.+)\]\((.+)\)/) ?? [];
    if (heading === "Summary") continue;
    if (marks === "#") {
      topics.push({ label: heading, icon: icons[heading], items: [] });
      open = [topics.at(-1).items];
    } else if (heading) {
      const isFirst = marks === "##" && !open[0].some((entry) => entry.items);
      const group = { label: heading, collapsed: !isFirst && !OPEN.includes(heading), items: [] };
      open = open.slice(0, marks.length - 1);
      open.at(-1).push(group);
      open.push(group.items);
    } else if (file) {
      const link = slug(file) === "index" ? "/" : `/${slug(file)}/`;
      topics.at(-1).link ??= link;
      open.at(-1).push(link === "/" ? { label, link } : { label, slug: slug(file) });
    }
  }
  return topics;
}

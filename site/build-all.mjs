// Builds the book of every release into one website: node build-all.mjs FOLDER
//
// FOLDER has `docs/src` of each release in a folder with the name of its tag, such as v0.5.1/docs/src. The newest one is at
// the top of the website, and each older one in a folder of its own, so /caravel/ is always the latest. The folder of the
// newest one only leads there, so that a program can link to the book of its own version, now and later.
import { spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { pages } from "./book.mjs";

const folder = resolve(process.argv[2] ?? "");
const dist = fileURLToPath(new URL("./dist", import.meta.url));
const tags = readdirSync(folder).filter((name) => /^v\d+\.\d+\.\d+$/.test(name));
if (tags.length === 0) throw new Error(`${folder} has no folder with the name of a release`);
const numbers = (tag) => tag.slice(1).split(".").map(Number);
tags.sort((a, b) => {
  const [x, y] = [numbers(a), numbers(b)];
  const n = x.findIndex((value, n) => value !== y[n]);
  return n < 0 ? 0 : y[n] - x[n];
});

const source = (tag) => join(folder, tag, "docs/src");
const versions = tags.map((tag, n) => ({
  tag,
  base: n === 0 ? "/caravel" : `/caravel/${tag}`,
  pages: pages(source(tag)),
}));
const work = mkdtempSync(join(tmpdir(), "caravel-docs-"));
const list = join(work, "versions.json");
writeFileSync(list, JSON.stringify(versions));

const site = join(work, "site");
for (const { tag, base } of versions) {
  console.log(`--- ${tag} at ${base}/`);
  const env = {
    ...process.env,
    DOCS_SOURCE: source(tag),
    DOCS_BASE: base,
    DOCS_VERSION: tag,
    DOCS_VERSIONS: list,
  };
  const { status } = spawnSync("npx", ["astro", "build", "--force"], { env, stdio: "inherit" });
  if (status !== 0) throw new Error(`the book of ${tag} cannot be built`);
  const to = base === "/caravel" ? site : join(site, tag);
  if (existsSync(join(to, "index.html"))) throw new Error(`${tag} is there already`);
  cpSync(dist, to, { recursive: true });
}
for (const page of versions[0].pages) {
  const path = page === "index" ? "" : `${page}/`;
  const file = join(site, versions[0].tag, path, "index.html");
  const to = `/caravel/${path}`;
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(
    file,
    `<!doctype html><title>Caravel</title><meta http-equiv="refresh" content="0; url=${to}"><link rel="canonical" href="${to}"><a href="${to}">${to}</a>\n`,
  );
}
rmSync(dist, { recursive: true });
cpSync(site, dist, { recursive: true });
rmSync(work, { recursive: true });

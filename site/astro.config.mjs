// The Caravel Book as a Starlight site. The pages live in ../docs/src; see book.mjs.
import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";
import linksValidator from "starlight-links-validator";
import sidebarTopics from "starlight-sidebar-topics";
import { book, topics } from "./book.mjs";
import { caravelGrammar } from "./caravel-grammar.mjs";

// Another one for the book of an older release; see build-all.mjs.
const base = process.env.DOCS_BASE ?? "/caravel";
const isOld = base !== "/caravel";

export default defineConfig({
  site: "https://caravel-io.github.io",
  base,
  integrations: [
    book(base),
    starlight({
      title: "Caravel",
      description: "Configuration management with Rust resources and Luau manifests",
      social: [{ icon: "github", label: "GitHub", href: "https://github.com/caravel-io/caravel" }],
      customCss: [
        "@fontsource-variable/inter",
        "@fontsource-variable/jetbrains-mono",
        "./src/styles/caravel.css",
      ],
      components: {
        ThemeSelect: "./src/components/ThemeSelect.astro",
        Banner: "./src/components/Banner.astro",
      },
      // Search engines should find the latest one.
      head: isOld ? [{ tag: "meta", attrs: { name: "robots", content: "noindex" } }] : [],
      expressiveCode: {
        themes: ["catppuccin-mocha", "catppuccin-latte"],
        shiki: { langs: [caravelGrammar] },
        styleOverrides: { borderRadius: "0.5rem", codeFontSize: "0.85rem" },
      },
      plugins: [
        sidebarTopics(topics()),
        // Fails the build on a link to a page or heading that does not exist.
        linksValidator(),
      ],
    }),
  ],
});

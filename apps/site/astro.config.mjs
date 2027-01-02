import { defineConfig } from "astro/config";
import react from "@astrojs/react";
import sitemap from "@astrojs/sitemap";
import documentationLinks from "./src/docs/markdown-links.mjs";
import { createScreenshotIntegration } from "./src/lib/screenshots.mjs";

// 部署路径可配：
// - Netlify（默认）：根路径
// - GitHub Pages：构建时由 actions/configure-pages 传入 SITE_BASE / SITE_URL（如 /Crossbow/）
const rawBase = (process.env.SITE_BASE ?? "/").trim();
const base =
  rawBase === "" || rawBase === "/"
    ? "/"
    : `/${rawBase.replace(/^\/+|\/+$/g, "")}/`;
const site = (
  process.env.SITE_URL || "https://crossbow-client.netlify.app"
)
  .trim()
  .replace(/\/+$/, "");

export default defineConfig({
  site,
  base,
  output: "static",
  trailingSlash: "never",
  integrations: [
    react(),
    sitemap({
      filter: (page) => !/\/404\/?$/.test(new URL(page).pathname),
    }),
    createScreenshotIntegration(),
  ],
  markdown: { remarkPlugins: [[documentationLinks, {base}]] },
});

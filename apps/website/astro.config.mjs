import sitemap from "@astrojs/sitemap";
import { defineConfig } from "astro/config";

const site = process.env.CORTEX_SITE_URL || undefined;

export default defineConfig({
	output: "static",
	trailingSlash: "always",
	base: process.env.CORTEX_SITE_BASE || "/",
	site,
	integrations: site ? [sitemap()] : [],
});

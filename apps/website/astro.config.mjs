import {defineConfig} from "astro/config";

export default defineConfig({
  output: "static",
  trailingSlash: "always",
  base: process.env.CORTEX_SITE_BASE || "/",
  site: process.env.CORTEX_SITE_URL || undefined,
});

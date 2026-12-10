import {defineConfig, devices} from "@playwright/test";

const base = (process.env.CORTEX_SITE_BASE ?? "/").replace(/\/$/, "");
const site = new URL("http://127.0.0.1:4328/");
if (
    (base && !/^\/(?:[A-Za-z0-9._~-]+\/)*[A-Za-z0-9._~-]+$/.test(base)) ||
    base.split("/").some((segment) => segment === "." || segment === "..")
) {
  throw new Error("CORTEX_SITE_BASE must be a normalized URL path.");
}
site.pathname = `${base}/`;

export default defineConfig({
  testDir: "./tests",
  fullyParallel: true,
  workers: 2,
  retries: 0,
  reporter: [["list"], ["html", {open: "never"}]],
  use: {
    baseURL: site.toString(),
    trace: "retain-on-failure",
    reducedMotion: "reduce",
    launchOptions: process.env.CORTEX_CHROME_PATH
        ? {
          executablePath: process.env.CORTEX_CHROME_PATH,
          args: process.env.CORTEX_CHROME_FLAGS?.trim()
              .split(/\s+/)
              .filter(Boolean),
        }
        : undefined,
  },
  projects: [
    {
      name: "Desktop",
      testMatch: "**/browser/*.spec.ts",
      use: {
        ...devices["Desktop Chrome"],
        viewport: {width: 1440, height: 900},
      },
    },
    {
      name: "Mobile viewport",
      testMatch: "**/browser/*.spec.ts",
      use: {
        ...devices["Desktop Chrome"],
        viewport: {width: 390, height: 844},
      },
    },
    {
      name: "Mobile performance",
      testMatch: "**/performance/*.spec.ts",
      use: {...devices["Pixel 7"], defaultBrowserType: "chromium"},
    },
  ],
  webServer: {
    command: "astro preview --host 127.0.0.1 --port 4328",
    env: {ASTRO_PREVIEW_BACKGROUND: "0"},
    url: site.toString(),
    reuseExistingServer: false,
  },
});

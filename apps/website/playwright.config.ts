import { defineConfig, devices } from "@playwright/test";

const base = (process.env.CORTEX_SITE_BASE ?? "/").replace(/\/$/, "");
const host = "http://127.0.0.1:4328";

export default defineConfig({
	testDir: "./tests/browser",
	fullyParallel: true,
	workers: 2,
	retries: 0,
	reporter: [["list"], ["html", { open: "never" }]],
	use: {
		baseURL: `${host}${base}/`,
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
			use: {
				...devices["Desktop Chrome"],
				viewport: { width: 1440, height: 900 },
			},
		},
		{
			name: "Mobile viewport",
			use: {
				...devices["Desktop Chrome"],
				viewport: { width: 390, height: 844 },
			},
		},
	],
	webServer: {
		command: "astro preview --host 127.0.0.1 --port 4328",
		env: { ASTRO_PREVIEW_BACKGROUND: "0" },
		url: `${host}${base}/`,
		reuseExistingServer: false,
	},
});

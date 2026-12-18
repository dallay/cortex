import process from "node:process";
import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
	testDir: "./e2e",
	testMatch: "laravel-*.spec.ts",
	globalSetup: "./e2e/global-setup.ts",
	outputDir: "./test-results-laravel",
	preserveOutput: "always",
	workers: 1,
	reporter: "list",
	use: {
		baseURL:
			process.env.LARAVEL_DASHBOARD_URL ?? "http://localhost:3773/dashboard/",
		headless: true,
		storageState: "e2e/.auth/admin.json",
	},
	projects: [
		{
			name: "chromium",
			use: { ...devices["Desktop Chrome"] },
		},
		{
			name: "mobile-chromium",
			use: { ...devices["Pixel 7"] },
		},
	],
});

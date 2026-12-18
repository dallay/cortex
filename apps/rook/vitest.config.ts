import { fileURLToPath } from "node:url";
import { configDefaults, defineConfig, mergeConfig } from "vitest/config";
import viteConfig from "./vite.config";

export default mergeConfig(
	viteConfig,
	defineConfig({
		test: {
			environment: "jsdom",
			exclude: [...configDefaults.exclude, "e2e/**"],
			root: fileURLToPath(new URL("./", import.meta.url)),
			coverage: {
				provider: "v8",
				thresholds: {
					statements: 83,
					branches: 72,
					functions: 79,
					lines: 84,
				},
				reporter: ["text", "lcov", "json"],
				reportsDirectory: "./coverage",
				exclude: [
					...(configDefaults.coverage.exclude || []),
					"e2e/**",
					"**/*.spec.ts",
					"**/*.config.ts",
					"public/build/**",
				],
			},
		},
	}),
);

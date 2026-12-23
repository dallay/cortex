import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath, URL } from "node:url";
import { codecovVitePlugin } from "@codecov/vite-plugin";
import inertia from "@inertiajs/vite";
import tailwindcss from "@tailwindcss/vite";
import vue from "@vitejs/plugin-vue";
import { defineConfig, normalizePath, type Plugin } from "vite";

// Backend target for the Vite dev server proxy. Keep the browser's localhost
// Host header: Rook rejects the proxy target's 127.0.0.1 host for management
// routes. Override via API_TARGET when the backend uses a non-default port.
const API_TARGET = process.env.API_TARGET ?? "http://127.0.0.1:3773";

// Base path: serve dashboard from /dashboard/ prefix
// This ensures assets are generated with correct /dashboard/assets/ paths
const BASE_PATH = process.env.BASE_PATH ?? "/dashboard/";

const SIMPLE_ICONS_IMPORT = "@iconify-json/simple-icons/icons.json";
const SIMPLE_ICONS_SUBSET_ID = "\0simple-icons-provider-subset";
const dashboardRequire = createRequire(
	fileURLToPath(new URL("./package.json", import.meta.url)),
);
const SIMPLE_ICONS_PATH = dashboardRequire.resolve(SIMPLE_ICONS_IMPORT);
const PROVIDER_ICON_PATH = normalizePath(
	fileURLToPath(
		new URL("./resources/js/components/ProviderIcon.vue", import.meta.url),
	),
);
const PROVIDER_ICON_NAMES = ["openai", "anthropic", "ollama", "googlegemini"];

function simpleIconsProviderSubset(): Plugin {
	let moduleCode: string | undefined;

	return {
		name: "simple-icons-provider-subset",
		enforce: "pre",
		resolveId(source, importer) {
			if (
				source !== SIMPLE_ICONS_IMPORT ||
				importer?.split("?")[0] !== PROVIDER_ICON_PATH
			) {
				return null;
			}

			return SIMPLE_ICONS_SUBSET_ID;
		},
		load(id) {
			if (id !== SIMPLE_ICONS_SUBSET_ID) return null;
			if (!moduleCode) {
				const iconSet = JSON.parse(readFileSync(SIMPLE_ICONS_PATH, "utf8")) as {
					prefix: string;
					width?: number;
					height?: number;
					icons: Record<string, unknown>;
				};
				const icons = Object.fromEntries(
					PROVIDER_ICON_NAMES.map((name) => {
						const icon = iconSet.icons[name];
						if (!icon) {
							throw new Error(`Simple Icons catalog is missing ${name}`);
						}
						return [name, icon];
					}),
				);
				moduleCode = `export default ${JSON.stringify({
					prefix: iconSet.prefix,
					width: iconSet.width,
					height: iconSet.height,
					icons,
				})};`;
			}
			return moduleCode;
		},
	};
}

function devApiTargetPlugin(): Plugin {
	return {
		name: "rook-dev-api-target",
		config(_config, { command }) {
			return {
				define: {
					__ROOK_DEV_API_TARGET__:
						command === "serve" && !process.env.VITEST
							? JSON.stringify(API_TARGET)
							: "undefined",
				},
			};
		},
	};
}

export default defineConfig({
	base: BASE_PATH,
	publicDir: "resources/static",
	plugins: [
		devApiTargetPlugin(),
		simpleIconsProviderSubset(),
		vue(),
		tailwindcss(),
		inertia({ ssr: false }),
		// Put the Codecov vite plugin after all other plugins
		codecovVitePlugin({
			enableBundleAnalysis: process.env.CODECOV_BUNDLE_ANALYSIS === "true",
			bundleName: "rook-dashboard",
			uploadToken: process.env.CODECOV_TOKEN || undefined,
			gitService: "github",
		}),
	],
	resolve: {
		// Use one Inertia router instance in pnpm and Bazel builds.
		dedupe: ["@inertiajs/vue3"],
		alias: {
			"@": fileURLToPath(new URL("./resources/js", import.meta.url)),
		},
	},
	test: {
		environment: "jsdom",
		// transform these packages so vitest can handle their ESM exports
		server: {
			deps: {
				inline: [
					"class-variance-authority",
					"clsx",
					"tailwind-merge",
					"reka-ui",
				],
			},
		},
	},
	server: {
		port: 4747,
		proxy: {
			"/api/": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/v1/": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/health": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/login": {
				target: API_TARGET,
				changeOrigin: false,
				bypass: (request) => {
					const accept = Array.isArray(request.headers.accept)
						? request.headers.accept.join(",")
						: (request.headers.accept ?? "");
					const inertiaHeader = request.headers["x-inertia"];
					const isInertiaRequest = Array.isArray(inertiaHeader)
						? inertiaHeader.some((value) => value.toLowerCase() === "true")
						: inertiaHeader?.toLowerCase() === "true";
					if (
						request.method === "GET" &&
						!isInertiaRequest &&
						accept.includes("text/html")
					) {
						return `${BASE_PATH}index.html`;
					}
				},
			},
			"/providers": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/api-keys": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/combos": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/model-aliases": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/usage": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/rate-limits": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/cache": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/telemetry": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/resilience": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/endpoints": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/settings": {
				target: API_TARGET,
				changeOrigin: false,
			},
			"/logout": {
				target: API_TARGET,
				changeOrigin: false,
			},
		},
	},
	build: {
		outDir: "public/build",
		manifest: "manifest.json",
		emptyOutDir: true,
	},
});

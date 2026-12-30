import { describe, expect, it } from "vitest";
import { navigationConfig } from "@/config/navigation";

describe("dashboard navigation", () => {
	it("preserves the main and secondary navigation entries", () => {
		expect(
			navigationConfig.main.map(({ titleKey, url, icon }) => [
				titleKey,
				url,
				icon,
			]),
		).toEqual([
			["nav.home", "/", "Home"],
			["nav.apiKeys", "/api-keys", "Key"],
			["nav.endpoints", "/endpoints", "ListOrdered"],
			["nav.playground", "/playground", "Terminal"],
			["nav.providers", "/providers", "Globe"],
			["nav.freeModels", "/free-models", "ListOrdered"],
			["nav.combos", "/combos", "CircleDot"],
			["nav.modelAliases", "/model-aliases", "Tags"],
			["nav.usage", "/usage", "ChartNoAxesCombined"],
			["nav.rateLimits", "/rate-limits", "Gauge"],
			["nav.cache", "/cache", "Database"],
			["nav.telemetry", "/telemetry", "Activity"],
			["nav.resilience", "/resilience", "ShieldCheck"],
			["nav.settings", "/settings", "Settings"],
		]);
		expect(
			navigationConfig.secondary.map(({ titleKey, url, icon }) => [
				titleKey,
				url,
				icon,
			]),
		).toEqual([
			["nav.issues", "https://github.com/dallay/cortex/issues", "FileSliders"],
			["nav.deepwiki", "https://deepwiki.com/dallay/cortex", "BookOpen"],
		]);
		expect(
			navigationConfig.secondary.every((item) =>
				item.url.startsWith("https://"),
			),
		).toBe(true);
		expect(navigationConfig.main[0].isActive).toBe(true);
		expect(navigationConfig.main[1].items).toEqual([
			{ titleKey: "nav.apiKeysList", url: "/api-keys" },
			{ titleKey: "nav.apiKeysCreate", url: "/api-keys/new" },
		]);
		expect(navigationConfig.main[4].items).toEqual([
			{ titleKey: "nav.providersCatalog", url: "/providers" },
			{ titleKey: "nav.providersQuota", url: "/providers/quota" },
		]);
	});

	it("exposes the free-model catalog", () => {
		expect(navigationConfig.main).toContainEqual({
			titleKey: "nav.freeModels",
			url: "/free-models",
			icon: "ListOrdered",
			fullPage: true,
		});
	});

	it("marks every non-Inertia SPA route in main navigation as fullPage", () => {
		const inertiaRoutes = new Set([
			"/",
			"/api-keys",
			"/endpoints",
			"/providers",
			"/usage",
			"/settings",
		]);
		const expectedSpaRoutes = [
			"/playground",
			"/free-models",
			"/combos",
			"/model-aliases",
			"/rate-limits",
			"/cache",
			"/telemetry",
			"/resilience",
		];

		const fullPageUrls = navigationConfig.main
			.filter((item) => item.fullPage === true)
			.map((item) => item.url);

		expect(fullPageUrls).toEqual(expectedSpaRoutes);

		for (const item of navigationConfig.main) {
			if (inertiaRoutes.has(item.url)) {
				expect(item.fullPage, `Inertia route ${item.url}`).toBeUndefined();
			} else {
				expect(item.fullPage, `SPA route ${item.url}`).toBe(true);
			}
		}
	});
});

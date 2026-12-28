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
			["nav.playground", "/playground", "MessageSquareCode"],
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
			["nav.support", "#", "LifeBuoy"],
			["nav.issues", "https://github.com/dallay/cortex/issues", "FileSliders"],
			["nav.feedback", "#", "Send"],
		]);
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

	it("exposes the playground route", () => {
		expect(navigationConfig.main).toContainEqual({
			titleKey: "nav.playground",
			url: "/playground",
			icon: "MessageSquareCode",
			fullPage: true,
		});
	});

	it("exposes the free-model catalog", () => {
		expect(navigationConfig.main).toContainEqual({
			titleKey: "nav.freeModels",
			url: "/free-models",
			icon: "ListOrdered",
			fullPage: true,
		});
	});
});

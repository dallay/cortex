/**
 * Navigation configuration — declarative, easy to extend.
 *
 * Adding a new menu item:
 * 1. Add entry to `main` or `secondary` array
 * 2. Add i18n key to locales/en.json and locales/es.json
 * 3. Icon must be registered in useNavigation.ts iconRegistry
 */
export interface NavSubItem {
	titleKey: string;
	url: string;
}

export interface NavItem {
	titleKey: string;
	url: string;
	icon: string;
	items?: NavSubItem[];
	isActive?: boolean;
	fullPage?: boolean;
}

export interface NavSection {
	items: NavItem[];
}

function navigationItem<
	const TitleKey extends string,
	const Url extends string,
	const Icon extends string,
>(
	titleKey: TitleKey,
	url: Url,
	icon: Icon,
	options: Pick<NavItem, "items" | "isActive" | "fullPage"> = {},
) {
	return { titleKey, url, icon, ...options };
}

export const navigationConfig = {
	main: [
		navigationItem("nav.home", "/", "Home", { isActive: true }),
		navigationItem("nav.apiKeys", "/api-keys", "Key", {
			items: [
				{ titleKey: "nav.apiKeysList", url: "/api-keys" },
				{ titleKey: "nav.apiKeysCreate", url: "/api-keys/new" },
			],
		}),
		navigationItem("nav.endpoints", "/endpoints", "ListOrdered"),
		navigationItem("nav.playground", "/playground", "Terminal", {
			fullPage: true,
		}),
		navigationItem("nav.providers", "/providers", "Globe", {
			items: [
				{ titleKey: "nav.providersCatalog", url: "/providers" },
				{ titleKey: "nav.providersQuota", url: "/providers/quota" },
			],
		}),
		navigationItem("nav.freeModels", "/free-models", "ListOrdered", {
			fullPage: true,
		}),
		navigationItem("nav.combos", "/combos", "CircleDot", {
			fullPage: true,
		}),
		navigationItem("nav.modelAliases", "/model-aliases", "Tags", {
			fullPage: true,
		}),
		navigationItem("nav.usage", "/usage", "ChartNoAxesCombined"),
		navigationItem("nav.rateLimits", "/rate-limits", "Gauge", {
			fullPage: true,
		}),
		navigationItem("nav.cache", "/cache", "Database", {
			fullPage: true,
		}),
		navigationItem("nav.telemetry", "/telemetry", "Activity", {
			fullPage: true,
		}),
		navigationItem("nav.resilience", "/resilience", "ShieldCheck", {
			fullPage: true,
		}),
		navigationItem("nav.settings", "/settings", "Settings"),
	] satisfies NavItem[],

	secondary: [
		navigationItem(
			"nav.issues",
			"https://github.com/dallay/cortex/issues",
			"FileSliders",
		),
		navigationItem(
			"nav.deepwiki",
			"https://deepwiki.com/dallay/cortex",
			"BookOpen",
		),
	] satisfies NavItem[],
} as const;

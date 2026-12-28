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
		navigationItem("nav.playground", "/playground", "MessageSquareCode", {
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
		navigationItem("nav.combos", "/combos", "CircleDot"),
		navigationItem("nav.modelAliases", "/model-aliases", "Tags"),
		navigationItem("nav.usage", "/usage", "ChartNoAxesCombined"),
		navigationItem("nav.rateLimits", "/rate-limits", "Gauge"),
		navigationItem("nav.cache", "/cache", "Database"),
		navigationItem("nav.telemetry", "/telemetry", "Activity"),
		navigationItem("nav.resilience", "/resilience", "ShieldCheck"),
		navigationItem("nav.settings", "/settings", "Settings"),
	] satisfies NavItem[],

	secondary: [
		navigationItem("nav.support", "#", "LifeBuoy"),
		navigationItem(
			"nav.issues",
			"https://github.com/dallay/cortex/issues",
			"FileSliders",
		),
		navigationItem("nav.feedback", "#", "Send"),
	] satisfies NavItem[],
} as const;

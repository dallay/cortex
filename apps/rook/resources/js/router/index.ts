import type {
	RouteLocationNormalized,
	RouteMeta,
	RouteRecordRaw,
} from "vue-router";
import { createRouter, createWebHistory } from "vue-router";
import { useProviderDescriptors } from "@/composables/useProviderDescriptors";
import { useAuthStore } from "@/stores/auth";

function lazyPageRoute<ComponentLoader extends () => Promise<unknown>>(
	path: string,
	name: string,
	component: ComponentLoader,
	meta?: RouteMeta,
) {
	return { path, name, component, ...(meta ? { meta } : {}) };
}

const routes: RouteRecordRaw[] = [
	{
		path: "/login",
		name: "Login",
		component: () => import("@/views/LoginView.vue"),
		meta: { guestOnly: true },
	},
	{
		path: "/",
		component: () => import("@/views/sidebar/index.vue"),
		meta: { requiresAuth: true },
		children: [
			lazyPageRoute("", "Home", () => import("@/views/HomeView.vue"), {
				title: "nav.home",
			}),
			lazyPageRoute(
				"endpoints",
				"Endpoints",
				() => import("@/views/EndpointsView.vue"),
				{ title: "nav.endpoints" },
			),
			lazyPageRoute(
				"playground",
				"Playground",
				() => import("@/views/PlaygroundView.vue"),
				{ title: "playground.title" },
			),
			lazyPageRoute(
				"api-keys",
				"API Keys",
				() => import("@/views/ApiKeysView.vue"),
				{ title: "nav.apiKeys" },
			),
			lazyPageRoute(
				"api-keys/new",
				"API Keys Create",
				() => import("@/views/ApiKeysView.vue"),
				{ title: "breadcrumb.apiKeysCreate" },
			),
			{
				// Provider section — nested so `route.matched.length === 3` on
				// detail/quota pages, which the breadcrumb uses to opt into a
				// 3-level rendering (Home → Providers → <sub-page>).
				path: "providers",
				meta: { title: "providers.catalog.title" },
				children: [
					{
						path: "",
						name: "Providers",
						component: () => import("@/views/ProvidersView.vue"),
						meta: { title: "providers.catalog.title" },
					},
					{
						path: ":providerKind",
						name: "Provider Details",
						component: () => import("@/views/ProviderDetailsView.vue"),
						meta: {
							title: "providers.details.title",
							// 3-level breadcrumb opt-in. The sidebar reads this and
							// resolves the last crumb from the `providerKind` param.
							breadcrumb: true,
						},
						beforeEnter: async (to) => {
							const { catalog, fetch, error } = useProviderDescriptors();
							if (catalog.value.length === 0) await fetch();
							if (error.value) return;
							const kind = to.params.providerKind;
							if (
								typeof kind !== "string" ||
								!catalog.value.some((entry) => entry.kind === kind)
							) {
								// Invalid kind — bounce back to the catalog so the user
								// sees a real page rather than a flash of an empty view.
								return { name: "Providers" };
							}
						},
					},
					{
						path: "quota",
						name: "Providers Quota",
						component: () => import("@/views/ProvidersQuotaView.vue"),
						meta: { title: "providers.quota.title" },
					},
				],
			},
			lazyPageRoute(
				"combos",
				"Combos",
				() => import("@/views/CombosView.vue"),
				{
					title: "nav.combos",
				},
			),
			lazyPageRoute(
				"model-aliases",
				"Model Aliases",
				() => import("@/views/ModelAliasesView.vue"),
				{ title: "nav.modelAliases" },
			),
			lazyPageRoute(
				"free-models",
				"Free Models",
				() => import("@/views/FreeModelsView.vue"),
				{ title: "freeModels.title" },
			),
			lazyPageRoute("usage", "Usage", () => import("@/views/UsageView.vue"), {
				title: "nav.usage",
			}),
			lazyPageRoute(
				"rate-limits",
				"Rate Limits",
				() => import("@/views/RateLimitsView.vue"),
				{ title: "nav.rateLimits" },
			),
			lazyPageRoute("cache", "Cache", () => import("@/views/CacheView.vue"), {
				title: "nav.cache",
			}),
			lazyPageRoute(
				"resilience",
				"Resilience",
				() => import("@/views/ResilienceView.vue"),
				{ title: "nav.resilience" },
			),
			lazyPageRoute(
				"telemetry",
				"Telemetry",
				() => import("@/views/TelemetryView.vue"),
				{ title: "nav.telemetry" },
			),
			lazyPageRoute(
				"settings",
				"Settings",
				() => import("@/views/SettingsView.vue"),
				{ title: "nav.settings" },
			),
		],
	},
];

export function getAuthRedirect(
	to: Pick<RouteLocationNormalized, "name" | "meta" | "matched">,
	isAuthenticated: boolean,
	bootstrapRequired: boolean,
): true | { name: string } {
	const requiresAuth = to.matched.some((r) => r.meta.requiresAuth);
	const guestOnly = to.matched.some((r) => r.meta.guestOnly);

	if (requiresAuth && !isAuthenticated) {
		return { name: "Login" };
	}

	if (guestOnly && isAuthenticated && !bootstrapRequired) {
		return { name: "Home" };
	}

	return true;
}

/**
 * Auth navigation handler — extracted so it can be unit-tested without a
 * live router or a real Pinia store. Accepts the auth store as a plain
 * object so callers can inject a mock in tests.
 *
 * Responsibilities:
 * 1. Lazy-load bootstrap status on the first navigation guard invocation.
 * 2. Surface bootstrap failures in the console but never block navigation.
 * 3. Delegate the actual redirect decision to {@link getAuthRedirect}.
 */
export async function handleAuthNavigation(
	to: Pick<RouteLocationNormalized, "name" | "meta" | "matched">,
	authStore: {
		initialized: boolean;
		isAuthenticated: boolean;
		bootstrapRequired: boolean;
		loadBootstrapStatus: () => Promise<void>;
	},
): Promise<true | { name: string }> {
	if (!authStore.initialized) {
		await authStore.loadBootstrapStatus().catch((err) => {
			console.error(
				"[router] bootstrap failed, allowing navigation to proceed",
				err,
			);
			authStore.initialized = true;
		});
	}

	return getAuthRedirect(
		to,
		authStore.isAuthenticated,
		authStore.bootstrapRequired,
	);
}

const router = createRouter({
	history: createWebHistory(import.meta.env.BASE_URL),
	routes,
});

router.beforeEach(async (to) => handleAuthNavigation(to, useAuthStore()));

export default router;

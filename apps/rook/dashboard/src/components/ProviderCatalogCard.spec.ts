/**
 * ProviderCatalogCard contract tests.
 *
 * The card is compact and presentational: it renders one catalog entry,
 * links to `/providers/<kind>`, displays connection & failed-connection
 * count badges, and exposes an enable/disable provider toggle whenever
 * the provider has at least one connection.
 */
import { flushPromises, mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import { createI18n } from "vue-i18n";
import { createMemoryHistory, createRouter } from "vue-router";
import { Badge } from "@/components/ui/badge";
import type { ProviderCatalogItem } from "@/composables/useProviderCatalog";
import type { CodexAccountsResponse } from "@/lib/api";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
import ProviderCatalogCard from "./ProviderCatalogCard.vue";

function makeItem(
	overrides: Partial<ProviderCatalogItem> = {},
): ProviderCatalogItem {
	const connectionCount = overrides.connectionCount ?? 2;
	const hasActiveConnections =
		overrides.hasActiveConnections ?? connectionCount > 0;
	return {
		kind: "openai",
		category: "api-key",
		displayNameKey: "providers.kind.openai.name",
		descriptionKey: "providers.kind.openai.description",
		defaultBaseUrl: "https://api.openai.com/v1",
		authTypes: ["apikey"],
		defaultModels: [],
		label: "OpenAI",
		iconKey: "openai",
		connectionCount,
		activeConnectionCount: hasActiveConnections ? connectionCount : 0,
		failedConnectionCount: 0,
		hasActiveConnections,
		allDisabled: connectionCount > 0 && !hasActiveConnections,
		configuredModels: [],
		...overrides,
	};
}

async function mountCard(
	item: ProviderCatalogItem,
	codexAccounts?: CodexAccountsResponse | null,
	locale: "en" | "es" = "en",
	codexAccountsLoading = false,
	toggling = false,
) {
	const router = createRouter({
		history: createMemoryHistory(),
		routes: [
			{ path: "/", name: "home", component: { template: "<div>home</div>" } },
			{
				path: "/providers/:providerKind",
				name: "provider-details",
				component: { template: "<div>details</div>" },
			},
		],
	});
	await router.push("/");
	await router.isReady();

	const wrapper = mount(ProviderCatalogCard, {
		props: { item, codexAccounts, codexAccountsLoading, toggling },
		global: {
			plugins: [
				createI18n({ legacy: false, locale, messages: { en, es } }),
				router,
			],
		},
	});

	return { wrapper, router };
}

describe("ProviderCatalogCard", () => {
	it("renders the translated display name and description without an Add button", async () => {
		const { wrapper } = await mountCard(makeItem());

		const title = wrapper.get('[data-testid="provider-card-openai"] h3');
		expect(title.text()).toBe("OpenAI");
		expect(wrapper.text()).toContain(
			"OpenAI's GPT models for chat and reasoning.",
		);
		expect(
			wrapper.find('[data-testid="provider-card-add-openai"]').exists(),
		).toBe(false);
	});

	it("falls back to the raw label when the i18n keys are missing", async () => {
		const { wrapper } = await mountCard(
			makeItem({
				kind: "custom-gateway",
				label: "Custom Gateway",
				displayNameKey: "",
				descriptionKey: "",
			}),
		);

		const title = wrapper.get(
			'[data-testid="provider-card-custom-gateway"] h3',
		);
		expect(title.text()).toBe("Custom Gateway");
		expect(wrapper.text().match(/Custom Gateway/g)).toHaveLength(2);
	});

	it("shows connection count badge and hides failed badge when there are no failures", async () => {
		const single = await mountCard(
			makeItem({ connectionCount: 1, failedConnectionCount: 0 }),
		);
		expect(
			single.wrapper
				.get('[data-testid="provider-card-connections-openai"]')
				.text(),
		).toContain("1 connection");
		expect(
			single.wrapper
				.find('[data-testid="provider-card-failed-openai"]')
				.exists(),
		).toBe(false);

		const plural = await mountCard(
			makeItem({ connectionCount: 3, failedConnectionCount: 0 }),
		);
		expect(
			plural.wrapper
				.get('[data-testid="provider-card-connections-openai"]')
				.text(),
		).toContain("3 connections");
	});

	it("shows a destructive failed-connections badge when failedConnectionCount > 0", async () => {
		const { wrapper } = await mountCard(
			makeItem({ connectionCount: 4, failedConnectionCount: 2 }),
		);

		const failedBadge = wrapper.get(
			'[data-testid="provider-card-failed-openai"]',
		);
		expect(failedBadge.text()).toContain("2 failed");
		expect(
			wrapper.get('[data-testid="provider-card-connections-openai"]').text(),
		).toContain("4 connections");
	});

	it("shows Not configured and hides the toggle when connectionCount is 0", async () => {
		const { wrapper } = await mountCard(
			makeItem({
				connectionCount: 0,
				hasActiveConnections: false,
				allDisabled: false,
			}),
		);

		expect(wrapper.text()).toContain("Not configured");
		expect(
			wrapper.find('[data-testid="provider-card-toggle-openai"]').exists(),
		).toBe(false);
	});

	it("shows Disabled badge and unchecked toggle when all connections are disabled", async () => {
		const { wrapper } = await mountCard(
			makeItem({
				connectionCount: 2,
				activeConnectionCount: 0,
				hasActiveConnections: false,
				allDisabled: true,
			}),
		);

		expect(
			wrapper.get('[data-testid="provider-card-disabled-openai"]').text(),
		).toContain("Disabled");
		expect(
			wrapper.find('[data-testid="provider-card-toggle-openai"]').exists(),
		).toBe(true);
	});

	it("emits toggle and does not navigate when the provider switch is clicked", async () => {
		const { wrapper, router } = await mountCard(
			makeItem({
				kind: "anthropic",
				connectionCount: 2,
				hasActiveConnections: true,
			}),
		);

		await wrapper
			.get('[data-testid="provider-card-toggle-anthropic"]')
			.trigger("click");
		await flushPromises();

		expect(wrapper.emitted("toggle")).toEqual([
			[{ kind: "anthropic", enabled: false }],
		]);
		expect(router.currentRoute.value.path).toBe("/");
	});

	it("links the card to the provider detail route and navigates on click", async () => {
		const { wrapper, router } = await mountCard(makeItem({ kind: "ollama" }));

		const link = wrapper.get('[data-testid="provider-card-link-ollama"]');
		expect(link.attributes("href")).toBe("/providers/ollama");

		await link.trigger("click");
		await flushPromises();

		expect(router.currentRoute.value.path).toBe("/providers/ollama");
	});

	it("renders distinct Azure auth cards without inline add actions", async () => {
		const apiKeyItem = makeItem({
			kind: "azure-openai",
			category: "api-key",
			displayNameKey: "providers.kind.azureOpenaiApiKey.name",
			descriptionKey: "providers.kind.azureOpenaiApiKey.description",
			catalogKey: "azure-openai-api-key",
			authType: "apikey",
		} as Partial<ProviderCatalogItem> & {
			catalogKey: string;
			authType: "apikey";
		});
		const oauthItem = makeItem({
			kind: "azure-openai",
			category: "oauth",
			displayNameKey: "providers.kind.azureOpenaiOauth.name",
			descriptionKey: "providers.kind.azureOpenaiOauth.description",
			catalogKey: "azure-openai-oauth",
			authType: "oauth",
		} as Partial<ProviderCatalogItem> & {
			catalogKey: string;
			authType: "oauth";
		});
		const apiKeyCard = await mountCard(apiKeyItem);
		const oauthCard = await mountCard(oauthItem);

		expect(
			apiKeyCard.wrapper
				.get('[data-testid="provider-card-azure-openai-api-key"] h3')
				.text(),
		).toBe("Azure OpenAI API Key");
		expect(
			oauthCard.wrapper
				.get('[data-testid="provider-card-azure-openai-oauth"] h3')
				.text(),
		).toBe("Azure OpenAI OAuth");
		expect(
			apiKeyCard.wrapper
				.get('[data-testid="provider-card-link-azure-openai-api-key"]')
				.attributes("href"),
		).toBe("/providers/azure-openai");
		expect(
			oauthCard.wrapper
				.get('[data-testid="provider-card-link-azure-openai-oauth"]')
				.attributes("href"),
		).toBe("/providers/azure-openai");
		expect(
			apiKeyCard.wrapper
				.find('[data-testid="provider-card-toggle-azure-openai-api-key"]')
				.exists(),
		).toBe(false);
		expect(
			oauthCard.wrapper
				.find('[data-testid="provider-card-toggle-azure-openai-oauth"]')
				.exists(),
		).toBe(false);
		expect(
			apiKeyCard.wrapper
				.find('[data-testid="provider-card-add-azure-openai-api-key"]')
				.exists(),
		).toBe(false);
		expect(
			oauthCard.wrapper
				.find('[data-testid="provider-card-add-azure-openai-oauth"]')
				.exists(),
		).toBe(false);

		await apiKeyCard.wrapper
			.get('[data-testid="provider-card-link-azure-openai-api-key"]')
			.trigger("click");
		await flushPromises();
		expect(apiKeyCard.router.currentRoute.value.path).toBe(
			"/providers/azure-openai",
		);

		await oauthCard.wrapper
			.get('[data-testid="provider-card-link-azure-openai-oauth"]')
			.trigger("click");
		await flushPromises();
		expect(oauthCard.router.currentRoute.value.path).toBe(
			"/providers/azure-openai",
		);
	});

	it("shows Codex account connection badges and failed count for expired accounts", async () => {
		const zero = await mountCard(
			makeItem({
				kind: "openai-codex",
				connectionCount: 0,
				hasActiveConnections: false,
			}),
			{ enabled: true, accounts: [], attempt: null },
		);
		expect(zero.wrapper.text()).toContain("Not configured");
		expect(
			zero.wrapper
				.find('[data-testid="provider-card-toggle-openai-codex"]')
				.exists(),
		).toBe(false);

		const pastEpochSeconds = Math.floor(Date.now() / 1000) - 3600;
		const futureEpochSeconds = Math.floor(Date.now() / 1000) + 3600;
		const withExpired = await mountCard(
			makeItem({
				kind: "openai-codex",
				connectionCount: 0,
				hasActiveConnections: false,
			}),
			{
				enabled: true,
				accounts: [
					{ id: "one", expiresAt: futureEpochSeconds },
					{ id: "two", expiresAt: pastEpochSeconds },
				],
				attempt: null,
			},
		);
		expect(
			withExpired.wrapper
				.get('[data-testid="provider-card-connections-openai-codex"]')
				.text(),
		).toContain("2 connections");
		expect(
			withExpired.wrapper
				.get('[data-testid="provider-card-failed-openai-codex"]')
				.text(),
		).toContain("1 failed");
	});

	it("shows checking and unavailable badges for Codex loading/disabled states", async () => {
		const checking = await mountCard(
			makeItem({ kind: "openai-codex", connectionCount: 0 }),
			null,
			"en",
			true,
		);
		expect(checking.wrapper.getComponent(Badge).text()).toBe(
			"Checking linked accounts",
		);

		const unavailable = await mountCard(
			makeItem({ kind: "openai-codex", connectionCount: 0 }),
			{ enabled: false, accounts: [], attempt: null },
		);
		expect(unavailable.wrapper.getComponent(Badge).text()).toBe("Unavailable");
	});

	it("localizes connection and failed badges in Spanish", async () => {
		const { wrapper } = await mountCard(
			makeItem({ connectionCount: 3, failedConnectionCount: 1 }),
			null,
			"es",
		);
		expect(
			wrapper.get('[data-testid="provider-card-connections-openai"]').text(),
		).toContain("3 conexiones");
		expect(
			wrapper.get('[data-testid="provider-card-failed-openai"]').text(),
		).toContain("1 fallida");
	});
});

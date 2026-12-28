import { flushPromises, shallowMount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ref } from "vue";
import { createI18n } from "vue-i18n";
import { Button } from "@/components/ui/button";
import type {
	CodexAccountsResponse,
	ProviderConnectionResponse,
} from "@/lib/api";
import en from "@/locales/en.json";
import ProvidersView from "./ProvidersView.vue";

const state = vi.hoisted(() => ({
	fetch: vi.fn(),
	providersFetch: vi.fn(),
	setKindActive: vi.fn(),
	modelsFetch: vi.fn(),
	routerPush: vi.fn(),
}));

const api = vi.hoisted(() => ({
	getCodexAccounts: vi.fn(),
	getSiwcAccounts: vi.fn(),
	setSiwcAccountDisabled: vi.fn(),
	discoverSiwcModels: vi.fn(),
	disconnectSiwcAccount: vi.fn(),
}));

vi.mock("vue-router", () => ({
	useRouter: () => ({ push: state.routerPush }),
}));

const mockProviders = ref<ProviderConnectionResponse[]>([]);

const mockLoading = ref(false);
const mockError = ref<string | null>(null);
const mockProvidersLoading = ref(false);
const mockProvidersError = ref<string | null>(null);

const mockItems = ref([
	{
		kind: "openai",
		category: "api-key",
		displayNameKey: "providers.kinds.openai",
		label: "OpenAI",
		descriptionKey: "providers.kinds.openaiDesc",
		capabilities: ["chat"],
	},
	{
		kind: "google",
		category: "oauth",
		displayNameKey: "providers.kinds.google",
		label: "Google",
		descriptionKey: "providers.kinds.googleDesc",
		capabilities: ["chat"],
	},
	{
		kind: "ollama",
		category: "local",
		displayNameKey: "providers.kinds.ollama",
		label: "Ollama",
		descriptionKey: "providers.kinds.ollamaDesc",
		capabilities: ["chat"],
	},
	{
		kind: "openai-codex",
		category: "oauth",
		displayNameKey: "providers.kind.openaiCodex.name",
		label: "OpenAI Codex",
		descriptionKey: "providers.kind.openaiCodex.description",
		capabilities: ["chat"],
	},
]);

vi.mock("@/lib/api", () => ({ useApi: () => api }));

vi.mock("@/composables/useProviders", () => ({
	useProviders: () => ({
		providers: mockProviders,
		update: vi.fn(),
		setKindActive: state.setKindActive,
		test: vi.fn(),
		fetch: state.providersFetch,
		loading: mockProvidersLoading,
		error: mockProvidersError,
	}),
}));
vi.mock("@/composables/useAvailableModels", () => ({
	useAvailableModels: () => ({ fetch: state.modelsFetch }),
}));
vi.mock("@/composables/useProviderCatalog", () => ({
	useProviderCatalog: () => ({
		items: mockItems,
		byCategory: (cat: string) =>
			ref(mockItems.value.filter((i) => i.category === cat)),
		fetch: state.fetch,
		loading: mockLoading,
		error: mockError,
	}),
}));

function mountView(options = {}) {
	return shallowMount(ProvidersView, {
		global: {
			plugins: [createI18n({ legacy: false, locale: "en", messages: { en } })],
			stubs: {
				EmptyState: false,
				Empty: false,
				EmptyContent: false,
				EmptyHeader: false,
				EmptyTitle: false,
				EmptyDescription: false,
				EmptyMedia: false,
			},
		},
		...options,
	});
}

describe("ProvidersView descriptor requests", () => {
	beforeEach(() => {
		mockProviders.value = [];
		mockLoading.value = false;
		mockError.value = null;
		mockProvidersLoading.value = false;
		mockProvidersError.value = null;
		mockItems.value = [
			{
				kind: "openai",
				category: "api-key",
				displayNameKey: "providers.kinds.openai",
				label: "OpenAI",
				descriptionKey: "providers.kinds.openaiDesc",
				capabilities: ["chat"],
			},
			{
				kind: "google",
				category: "oauth",
				displayNameKey: "providers.kinds.google",
				label: "Google",
				descriptionKey: "providers.kinds.googleDesc",
				capabilities: ["chat"],
			},
			{
				kind: "ollama",
				category: "local",
				displayNameKey: "providers.kinds.ollama",
				label: "Ollama",
				descriptionKey: "providers.kinds.ollamaDesc",
				capabilities: ["chat"],
			},
			{
				kind: "openai-codex",
				category: "oauth",
				displayNameKey: "providers.kind.openaiCodex.name",
				label: "OpenAI Codex",
				descriptionKey: "providers.kind.openaiCodex.description",
				capabilities: ["chat"],
			},
		];
		state.fetch.mockReset();
		state.providersFetch.mockReset();
		state.setKindActive.mockReset().mockResolvedValue(true);
		state.modelsFetch.mockReset();
		api.getCodexAccounts.mockReset().mockResolvedValue({
			enabled: true,
			accounts: [],
			attempt: null,
		});
		api.getSiwcAccounts.mockReset().mockResolvedValue({
			state: "not_configured",
			accounts: [],
			usageSettingsUrl: "https://chatgpt.com/#settings/Usage",
		});
	});

	it("keeps Sign in with ChatGPT discoverable when SIWC is not configured and Codex is disabled", async () => {
		api.getCodexAccounts.mockResolvedValueOnce({
			enabled: false,
			accounts: [],
			attempt: null,
		});
		const view = mountView({
			global: {
				plugins: [
					createI18n({ legacy: false, locale: "en", messages: { en } }),
				],
				stubs: {
					SiwcAccountsSection: false,
					ErrorBanner: false,
					LoadingState: false,
				},
			},
		});
		await flushPromises();

		expect(api.getSiwcAccounts).toHaveBeenCalled();
		const section = view.get('[data-testid="siwc-accounts-section"]');
		expect(section.text()).toContain(en.providers.siwc.title);
		expect(view.get('[data-testid="siwc-setup-required"]').text()).toContain(
			"[server.siwc]",
		);
		// The legacy Codex card is hidden, but that never hides SIWC.
		const codexSection = view
			.findAllComponents({ name: "ProviderCategorySection" })
			.find((s) =>
				(s.props("items") as Array<{ kind: string }>).some(
					(item) => item.kind === "openai-codex",
				),
			);
		expect(codexSection).toBeUndefined();
		// No fake readiness and no credential entry.
		expect(section.text()).not.toContain(en.providers.siwc.state.ready);
		expect(section.find("input").exists()).toBe(false);
	});

	it("keeps SIWC findable by search and the OAuth category", async () => {
		const view = mountView();
		await flushPromises();
		const filter = view.findComponent({ name: "ProviderCatalogFilter" });
		const shown = () =>
			view.findComponent({ name: "SiwcAccountsSection" }).exists();
		expect(shown()).toBe(true);
		for (const query of ["chatgpt", "Sign in", "siwc"]) {
			filter.vm.$emit("update:searchQuery", query);
			await flushPromises();
			expect(shown(), query).toBe(true);
		}
		filter.vm.$emit("update:searchQuery", "ollama");
		await flushPromises();
		expect(shown()).toBe(false);
		filter.vm.$emit("update:searchQuery", "");
		filter.vm.$emit("update:activeCategory", "oauth");
		await flushPromises();
		expect(shown()).toBe(true);
		filter.vm.$emit("update:activeCategory", "api-key");
		await flushPromises();
		expect(shown()).toBe(false);
	});

	it("counts the visible SIWC section as a search match, so searching it shows no empty state", async () => {
		const view = mountView();
		await flushPromises();
		const filter = view.findComponent({ name: "ProviderCatalogFilter" });
		filter.vm.$emit("update:searchQuery", "siwc");
		await flushPromises();
		expect(view.findComponent({ name: "SiwcAccountsSection" }).exists()).toBe(
			true,
		);
		expect(view.text()).not.toContain(en.providers.catalog.noResults);
		expect(view.text()).not.toContain(en.providers.catalog.filterAll);

		// A query matching neither the catalog nor SIWC still reports no results.
		filter.vm.$emit("update:searchQuery", "no-such-provider");
		await flushPromises();
		expect(view.findComponent({ name: "SiwcAccountsSection" }).exists()).toBe(
			false,
		);
		expect(view.text()).toContain(en.providers.catalog.noResults);
	});

	it("still shows the SIWC section with a retry when its snapshot cannot be loaded", async () => {
		api.getSiwcAccounts.mockReset().mockRejectedValueOnce(new Error("offline"));
		api.getSiwcAccounts.mockResolvedValueOnce({
			state: "authorization_required",
			accounts: [],
			usageSettingsUrl: "https://chatgpt.com/#settings/Usage",
		});
		const view = mountView({
			global: {
				plugins: [
					createI18n({ legacy: false, locale: "en", messages: { en } }),
				],
				stubs: {
					SiwcAccountsSection: false,
					ErrorBanner: false,
					LoadingState: false,
				},
			},
		});
		await flushPromises();
		expect(view.find('[data-testid="siwc-accounts-section"]').exists()).toBe(
			true,
		);
		const banner = view
			.findAllComponents({ name: "ErrorBanner" })
			.find((b) => b.props("message") === en.providers.siwc.error);
		expect(banner).toBeDefined();
		(banner?.props("onRetry") as (() => void) | undefined)?.();
		await flushPromises();
		// The configured path (with its guided Connect action) is back.
		expect(view.find('[data-testid="siwc-connect-open"]').exists()).toBe(true);
	});

	it("fetches providers, models, and descriptors on mount", () => {
		mountView();
		expect(state.providersFetch).toHaveBeenCalledOnce();
		expect(state.modelsFetch).toHaveBeenCalledOnce();
		expect(state.fetch).toHaveBeenCalledOnce();
	});

	it("loads Codex accounts with an abort signal and passes the snapshot to its catalog section", async () => {
		const snapshot: CodexAccountsResponse = {
			enabled: true,
			accounts: [{ id: "linked-one" }],
			attempt: null,
		};
		api.getCodexAccounts.mockResolvedValueOnce(snapshot);
		const wrapper = mountView();
		await flushPromises();

		expect(api.getCodexAccounts).toHaveBeenCalledWith(expect.any(AbortSignal));
		const codexSection = wrapper
			.findAllComponents({ name: "ProviderCategorySection" })
			.find((section) =>
				(section.props("items") as Array<{ kind: string }>).some(
					(item) => item.kind === "openai-codex",
				),
			);
		expect(codexSection?.props("codexAccounts")).toEqual(snapshot);
	});

	it("keeps Codex account loading distinct until the initial request settles", async () => {
		let resolveInitial!: (snapshot: CodexAccountsResponse) => void;
		api.getCodexAccounts.mockReturnValueOnce(
			new Promise((resolve) => {
				resolveInitial = resolve;
			}),
		);
		const wrapper = mountView();
		const codexSection = wrapper
			.findAllComponents({ name: "ProviderCategorySection" })
			.find((section) =>
				(section.props("items") as Array<{ kind: string }>).some(
					(item) => item.kind === "openai-codex",
				),
			);

		expect(codexSection?.props("codexAccountsLoading")).toBe(true);

		resolveInitial({ enabled: true, accounts: [], attempt: null });
		await flushPromises();

		expect(codexSection?.props("codexAccountsLoading")).toBe(false);
	});

	it("hides openai-codex when disabled and shows error banner when account fetch fails", async () => {
		api.getCodexAccounts.mockResolvedValueOnce({
			enabled: false,
			accounts: [],
			attempt: null,
		});
		const disabled = mountView();
		await flushPromises();
		const disabledSection = disabled
			.findAllComponents({ name: "ProviderCategorySection" })
			.find((section) =>
				(section.props("items") as Array<{ kind: string }>).some(
					(item) => item.kind === "openai-codex",
				),
			);
		expect(disabledSection).toBeUndefined();

		api.getCodexAccounts.mockRejectedValueOnce(new Error("request failed"));
		const failed = mountView();
		await flushPromises();
		const failedSection = failed
			.findAllComponents({ name: "ProviderCategorySection" })
			.find((section) =>
				(section.props("items") as Array<{ kind: string }>).some(
					(item) => item.kind === "openai-codex",
				),
			);
		expect(failedSection?.props("codexAccounts")).toBeNull();
		expect(failedSection?.props("codexAccountsLoading")).toBe(false);
		expect(
			failed
				.findAllComponents({ name: "ErrorBanner" })
				.some((banner) =>
					String(banner.props("message")).includes("Codex accounts"),
				),
		).toBe(true);
	});

	it("shows loading while the descriptor request is pending and items are empty", () => {
		mockLoading.value = true;
		mockItems.value = [];
		const wrapper = mountView();
		expect(wrapper.findComponent({ name: "LoadingState" }).exists()).toBe(true);
		expect(wrapper.findComponent({ name: "EmptyState" }).exists()).toBe(false);
	});

	it("shows the descriptor error and retries the descriptor request", async () => {
		mockError.value = "Descriptor request failed";
		const wrapper = mountView();
		const banner = wrapper.findComponent({ name: "ErrorBanner" });
		expect(banner.props("message")).toBe(mockError.value);
		state.fetch.mockClear();
		(banner.props("onRetry") as (() => void) | undefined)?.();
		await flushPromises();
		expect(state.fetch).toHaveBeenCalledOnce();
	});

	it("keeps sections visible when descriptors error occurs but items already exist", () => {
		mockError.value = "Refetch failed";
		const wrapper = mountView();
		expect(wrapper.findComponent({ name: "LoadingState" }).exists()).toBe(
			false,
		);
		expect(wrapper.findComponent({ name: "ErrorBanner" }).exists()).toBe(true);
		const sections = wrapper.findAllComponents({
			name: "ProviderCategorySection",
		});
		// shallowMount stubs ProviderCategorySection, so all 7 category slots render.
		// Only 3 have items in the mock data.
		expect(sections.length).toBeGreaterThan(0);
	});

	it("shows provider error banner and retries provider fetch", async () => {
		mockProvidersError.value = "Failed to load providers";
		const wrapper = mountView();
		const banners = wrapper.findAllComponents({ name: "ErrorBanner" });
		expect(banners.length).toBeGreaterThan(0);
		(banners[0].props("onRetry") as (() => void) | undefined)?.();
		await flushPromises();
		expect(state.providersFetch).toHaveBeenCalledTimes(2); // once on mount, once on retry
	});

	it("renders sections and filters by category", async () => {
		const wrapper = mountView();
		const sections = wrapper.findAllComponents({
			name: "ProviderCategorySection",
		});
		// shallowMount stubs ProviderCategorySection, so all 7 category slots render.
		expect(sections.length).toBeGreaterThan(0);

		const filter = wrapper.findComponent({ name: "ProviderCatalogFilter" });
		filter.vm.$emit("update:activeCategory", "api-key");
		await flushPromises();

		const filteredSections = wrapper.findAllComponents({
			name: "ProviderCategorySection",
		});
		expect(filteredSections.length).toBe(1);
	});

	it("splits Azure authentication options into their own catalog categories", async () => {
		const azureItem = {
			kind: "azure-openai",
			category: "oauth",
			displayNameKey: "providers.kind.azureOpenai.name",
			label: "Azure OpenAI",
			descriptionKey: "providers.kind.azureOpenai.description",
			capabilities: ["chat"],
			authTypes: ["apikey", "oauth"],
		} as (typeof mockItems.value)[number];
		mockItems.value = [...mockItems.value, azureItem];
		const wrapper = mountView();

		const sections = wrapper.findAllComponents({
			name: "ProviderCategorySection",
		});
		const apiKeySection = sections.find(
			(section) =>
				(section.props("category") as { kind: string }).kind === "api-key",
		);
		const oauthSection = sections.find(
			(section) =>
				(section.props("category") as { kind: string }).kind === "oauth",
		);
		const apiKeyOption = (
			apiKeySection?.props("items") as Array<{
				kind: string;
				catalogKey?: string;
				authType?: string;
			}>
		)?.find((item) => item.kind === "azure-openai");
		const oauthOption = (
			oauthSection?.props("items") as Array<{
				kind: string;
				catalogKey?: string;
				authType?: string;
			}>
		)?.find((item) => item.kind === "azure-openai");

		expect(apiKeyOption).toMatchObject({
			catalogKey: "azure-openai-api-key",
			authType: "apikey",
		});
		expect(oauthOption).toMatchObject({
			catalogKey: "azure-openai-oauth",
			authType: "oauth",
		});
	});

	it("counts Azure connections and failures separately for each auth option", async () => {
		const azureItem = {
			kind: "azure-openai",
			category: "oauth",
			displayNameKey: "providers.kind.azureOpenai.name",
			label: "Azure OpenAI",
			descriptionKey: "providers.kind.azureOpenai.description",
			capabilities: ["chat"],
			authTypes: ["apikey", "oauth"],
			connectionCount: 2,
			activeConnectionCount: 1,
			failedConnectionCount: 1,
			hasActiveConnections: true,
			allDisabled: false,
		} as (typeof mockItems.value)[number];
		mockItems.value = [...mockItems.value, azureItem];
		const makeAzureConnection = (
			id: string,
			authType: "apiKey" | "oauth",
			isActive: boolean,
			status: "active" | "unhealthy",
		) =>
			({
				id,
				providerKind: "azure-openai",
				providerRuntimeId: id,
				authType,
				name: id,
				priority: 1,
				isActive,
				config: {},
				testStatus: {
					status,
					lastTestAt: null,
					latencyMs: null,
					error: status === "unhealthy" ? "unavailable" : null,
				},
				createdAt: "2026-01-01T00:00:00Z",
				updatedAt: "2026-01-01T00:00:00Z",
			}) as ProviderConnectionResponse;
		mockProviders.value = [
			makeAzureConnection("azure-key", "apiKey", false, "unhealthy"),
			makeAzureConnection("azure-oauth", "oauth", true, "active"),
		];

		const wrapper = mountView();
		const options = wrapper
			.findAllComponents({ name: "ProviderCategorySection" })
			.flatMap((section) =>
				(section.props("items") as Array<Record<string, unknown>>).filter(
					(item) => item.kind === "azure-openai",
				),
			);

		expect(options).toEqual(
			expect.arrayContaining([
				expect.objectContaining({
					authType: "apikey",
					connectionCount: 1,
					activeConnectionCount: 0,
					failedConnectionCount: 1,
					hasActiveConnections: false,
					allDisabled: true,
				}),
				expect.objectContaining({
					authType: "oauth",
					connectionCount: 1,
					activeConnectionCount: 1,
					failedConnectionCount: 0,
					hasActiveConnections: true,
					allDisabled: false,
				}),
			]),
		);
	});

	it.each([
		{ category: "api-key", authType: "apikey" },
		{ category: "oauth", authType: "oauth" },
	] as const)(
		"does not open the Azure $authType setup dialog from the catalog",
		async ({ category, authType }) => {
			const azureItem = {
				kind: "azure-openai",
				category: "oauth",
				displayNameKey: "providers.kind.azureOpenai.name",
				label: "Azure OpenAI",
				descriptionKey: "providers.kind.azureOpenai.description",
				capabilities: ["chat"],
				authTypes: ["apikey", "oauth"],
			} as (typeof mockItems.value)[number];
			mockItems.value = [...mockItems.value, azureItem];
			const wrapper = mountView();
			const section = wrapper
				.findAllComponents({ name: "ProviderCategorySection" })
				.find(
					(section) =>
						(section.props("category") as { kind: string }).kind === category,
				);

			section?.vm.$emit("add", {
				kind: "azure-openai",
				authType,
			});
			await flushPromises();

			const dialog = wrapper.findComponent({ name: "AddProviderDialog" });
			expect(dialog.props("open")).toBe(false);
		},
	);

	it("filters items by search query and shows empty state when no matches found", async () => {
		const wrapper = mountView();
		const filter = wrapper.findComponent({ name: "ProviderCatalogFilter" });

		// Filter matching one item
		filter.vm.$emit("update:searchQuery", "openai");
		await flushPromises();
		expect(wrapper.findComponent({ name: "EmptyState" }).exists()).toBe(false);

		// Filter with no match
		filter.vm.$emit("update:searchQuery", "nonexistent-query");
		await flushPromises();
		const emptyState = wrapper.findComponent({ name: "EmptyState" });
		expect(emptyState.exists()).toBe(true);

		// Reset filter via button in empty state
		const resetButton = wrapper.findComponent(Button);
		expect(resetButton.exists()).toBe(true);
		await resetButton.trigger("click");
		await flushPromises();
		expect(wrapper.findComponent({ name: "EmptyState" }).exists()).toBe(false);
	});

	it("uses compatible matches for visibility and category-specific empty state", async () => {
		mockProviders.value = [
			{
				id: "custom",
				name: "Private Endpoint",
				providerKind: "openai-compatible",
			} as ProviderConnectionResponse,
		];
		const wrapper = mountView();
		const filter = wrapper.findComponent({ name: "ProviderCatalogFilter" });
		filter.vm.$emit("update:searchQuery", " private ");
		await flushPromises();
		const section = wrapper.findComponent({
			name: "CompatibleConnectionsSection",
		});
		expect(section.exists()).toBe(true);
		expect(section.props("providers")).toEqual(mockProviders.value);
		expect(wrapper.findComponent({ name: "EmptyState" }).exists()).toBe(false);
		filter.vm.$emit("update:searchQuery", "google");
		filter.vm.$emit("update:activeCategory", "compatible");
		await flushPromises();
		expect(
			wrapper.findComponent({ name: "CompatibleConnectionsSection" }).exists(),
		).toBe(false);
		expect(wrapper.findComponent({ name: "EmptyState" }).exists()).toBe(true);
	});

	it("refreshes the parent provider state after saving a connection", async () => {
		const wrapper = mountView();
		wrapper.findComponent({ name: "AddProviderDialog" }).vm.$emit("saved");
		await flushPromises();
		expect(state.providersFetch).toHaveBeenCalledTimes(2);
	});

	it("toggles all connections for a provider kind when a category section emits toggle", async () => {
		const wrapper = mountView();
		wrapper
			.findComponent({ name: "ProviderCategorySection" })
			.vm.$emit("toggle", { kind: "openai", enabled: false });
		await flushPromises();
		expect(state.setKindActive).toHaveBeenCalledWith("openai", false);
		expect(state.modelsFetch).toHaveBeenCalledTimes(2);
	});

	it("opens and closes AddProviderDialog on compatible section add, saved, and deleted events", async () => {
		const wrapper = mountView();
		const section = wrapper.findComponent({
			name: "CompatibleConnectionsSection",
		});
		const dialog = wrapper.findComponent({ name: "AddProviderDialog" });

		expect(dialog.props("open")).toBe(false);

		// Open dialog
		section.vm.$emit("add", "openai-compatible");
		await flushPromises();
		expect(dialog.props("open")).toBe(true);
		expect(dialog.props("providerKind")).toBe("openai-compatible");

		// Close via saved
		dialog.vm.$emit("saved");
		await flushPromises();
		expect(dialog.props("open")).toBe(false);

		// Open and close via deleted
		section.vm.$emit("add", "anthropic-compatible");
		await flushPromises();
		expect(dialog.props("open")).toBe(true);
		dialog.vm.$emit("deleted");
		await flushPromises();
		expect(dialog.props("open")).toBe(false);
	});
});

import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, ref } from "vue";
import { createI18n } from "vue-i18n";
import { createMemoryHistory, createRouter } from "vue-router";
import { useProviderDescriptors } from "@/composables/useProviderDescriptors";
import {
	type ProviderConnectionResponse,
	type ProviderDescriptorResponse,
	useApi,
} from "@/lib/api";
import en from "@/locales/en.json";
import ProviderDetailsView from "./ProviderDetailsView.vue";

// ---------------------------------------------------------------------------
// Composable mocks — prevent real HTTP calls
// ---------------------------------------------------------------------------

const mockFetchProviders = vi.fn().mockResolvedValue(undefined);
const mockRefreshOAuth = vi.fn().mockResolvedValue(true);
const mockTestConnection = vi
	.fn()
	.mockResolvedValue({ valid: true, status: "ok" });
const mockRemoveConnection = vi.fn().mockResolvedValue(true);
const mockUpdateConnection = vi.fn().mockResolvedValue(undefined);
const mockSetKindActive = vi.fn().mockResolvedValue(true);
const mockProvidersState: {
	value: Array<{
		id: string;
		providerKind: string;
		providerRuntimeId?: string;
		name?: string;
		authType?: string;
		priority?: number;
		isActive?: boolean;
		testStatus?: { status: string };
		updatedAt?: string;
	}>;
} = { value: [] };

vi.mock("@/composables/useProviders", () => ({
	useProviders: () => ({
		providers: mockProvidersState,
		loading: ref(false),
		error: ref(null),
		fetch: mockFetchProviders,
		test: mockTestConnection,
		update: mockUpdateConnection,
		setKindActive: mockSetKindActive,
		remove: mockRemoveConnection,
		refreshOAuth: mockRefreshOAuth,
	}),
}));

vi.mock("@/composables/useAvailableModels", () => ({
	useAvailableModels: () => ({
		modelsByProvider: { value: [] },
		fetch: vi.fn().mockResolvedValue(undefined),
	}),
}));

vi.mock("@/composables/useProviderCatalog", () => ({
	useProviderCatalog: () => ({
		byKind: { value: new Map() },
	}),
}));

// ---------------------------------------------------------------------------
// Stub heavy child components
// ---------------------------------------------------------------------------

const codexSectionStart = vi.hoisted(() => vi.fn());

vi.mock("@/components/AddProviderDialog.vue", () => ({
	default: defineComponent({
		name: "AddProviderDialog",
		props: ["open", "providerKind", "mode", "connectionId", "authType"],
		emits: ["saved", "deleted", "update:open"],
		template: '<div data-testid="add-dialog" />',
	}),
}));
vi.mock("@/components/CodexAccountsSection.vue", () => ({
	default: defineComponent({
		name: "CodexAccountsSection",
		emits: ["summaryChange"],
		setup(_, { emit, expose }) {
			expose({ start: codexSectionStart });
			emit("summaryChange", {
				accountCount: 1,
				canStart: true,
				busy: false,
				pending: false,
			});
			return {};
		},
		template: '<div data-testid="codex-accounts-section" />',
	}),
}));
vi.mock("@/components/ConnectionListItem.vue", () => ({
	default: defineComponent({
		props: ["connection", "models", "testing", "busy"],
		emits: ["refresh", "test", "edit", "delete", "toggle"],
		template:
			'<div data-testid="connection-item">' +
			"<button data-testid=\"refresh-button\" @click=\"$emit('refresh', connection?.id ?? 'conn-1')\" />" +
			"<button data-testid=\"test-button\" @click=\"$emit('test', connection?.id ?? 'conn-1')\" />" +
			"<button data-testid=\"delete-button\" @click=\"$emit('delete', connection?.id ?? 'conn-1')\" />" +
			"<button data-testid=\"toggle-button\" @click=\"$emit('toggle', {id: connection?.id ?? 'conn-1', enabled: false})\" />" +
			"</div>",
	}),
}));
vi.mock("@/components/LoadingState.vue", () => ({
	default: defineComponent({ template: '<div data-testid="loading" />' }),
}));
vi.mock("@/components/ErrorBanner.vue", () => ({
	default: defineComponent({
		name: "ErrorBanner",
		props: ["message", "onRetry", "onDismiss"],
		template:
			'<div data-testid="error-banner"><button v-if="onRetry" data-testid="retry-button" @click="onRetry()" /></div>',
	}),
}));
vi.mock("@/components/EmptyState.vue", () => ({
	default: defineComponent({
		props: ["title"],
		template: '<div data-testid="empty-state"><slot name="actions" /></div>',
	}),
}));

// ---------------------------------------------------------------------------
// Test helpers
// ---------------------------------------------------------------------------

function buildRouter(initialPath: string) {
	const router = createRouter({
		history: createMemoryHistory(),
		routes: [
			{
				path: "/providers",
				name: "Providers",
				component: defineComponent({ template: "<div />" }),
			},
			{
				path: "/providers/:providerKind",
				name: "Provider Details",
				component: ProviderDetailsView,
				props: true,
			},
		],
	});
	router.push(initialPath);
	return router;
}

const i18n = createI18n({
	legacy: false,
	locale: "en",
	messages: { en },
});

async function mountView(
	path: string,
	descriptorsList: ProviderDescriptorResponse[] = [
		"openai",
		"ollama-cloud",
		"xai",
	].map((id) => ({
		id: id as ProviderDescriptorResponse["id"],
		label: id === "openai" ? "OpenAI" : id === "xai" ? "xAI" : "Ollama Cloud",
		category: "api-key",
		protocol: "openAiChat",
		authKinds: ["apiKey"],
		supportsOAuth: false,
		iconKey: id,
		capabilityCeiling: {
			tools: "unknown",
			vision: "unknown",
			reasoning: "unknown",
			streaming: "unknown",
			contextTokens: null,
		},
	})),
) {
	const { descriptors } = useProviderDescriptors();
	descriptors.value = [];
	vi.spyOn(useApi(), "getProviderDescriptors").mockResolvedValue(
		descriptorsList,
	);
	setActivePinia(createPinia());
	const router = buildRouter(path);
	await router.isReady();
	const wrapper = mount(ProviderDetailsView, {
		global: {
			plugins: [router, i18n],
		},
	});
	await flushPromises();
	return { wrapper, router };
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe("ProviderDetailsView", () => {
	beforeEach(() => {
		setActivePinia(createPinia());
		vi.clearAllMocks();
		mockProvidersState.value = [];
	});

	it("accepts descriptor-only xAI routes and uses the descriptor label", async () => {
		const { wrapper, router } = await mountView("/providers/xai");
		expect(wrapper.text()).toContain("xAI");
		expect(router.currentRoute.value.name).toBe("Provider Details");
	});

	it("renders the provider display name in the header", async () => {
		const { wrapper } = await mountView("/providers/openai");
		expect(wrapper.text()).toContain("OpenAI");
	});

	it("applies the saved connection to the detail list immediately", async () => {
		mockProvidersState.value = [
			{ id: "conn-1", providerKind: "openai", name: "Original name" },
		];
		const { wrapper } = await mountView("/providers/openai");
		const updatedConnection = {
			id: "conn-1",
			providerKind: "openai",
			providerRuntimeId: "openai-runtime",
			authType: "apiKey",
			name: "Updated name",
			priority: 2,
			isActive: false,
			config: {
				maxConcurrent: 10,
				quotaWindowThresholds: { warning: 0.8, error: 0.95 },
				defaultModel: null,
				baseUrl: null,
			},
			testStatus: {
				status: "neverTested",
				lastTestAt: null,
				latencyMs: null,
				error: null,
			},
			createdAt: "2026-01-01T00:00:00Z",
			updatedAt: "2026-01-01T00:00:01Z",
		} as ProviderConnectionResponse;
		const dialogs = wrapper.findAllComponents({ name: "AddProviderDialog" });
		dialogs[1]?.vm.$emit("saved", updatedConnection);
		await flushPromises();

		expect(mockProvidersState.value).toHaveLength(1);
		expect(mockProvidersState.value[0]).toMatchObject({
			id: "conn-1",
			name: "Updated name",
			isActive: false,
		});
	});

	it("keeps Azure API Key and OAuth connections together with explicit add actions", async () => {
		mockProvidersState.value = [
			{
				id: "azure-key",
				providerKind: "azure-openai",
				providerRuntimeId: "azure-key",
				authType: "apiKey",
				name: "Azure API Key",
				priority: 1,
				isActive: true,
				testStatus: { status: "neverTested" },
			},
			{
				id: "azure-oauth",
				providerKind: "azure-openai",
				providerRuntimeId: "azure-oauth",
				authType: "oauth",
				name: "Azure OAuth",
				priority: 2,
				isActive: true,
				testStatus: { status: "neverTested" },
			},
		];
		const azureDescriptor: ProviderDescriptorResponse = {
			id: "azure-openai" as ProviderDescriptorResponse["id"],
			label: "Azure OpenAI",
			category: "oauth",
			protocol: "openAiChat",
			authKinds: ["apiKey", "oauth"],
			supportsOAuth: true,
			iconKey: "azure-openai",
			capabilityCeiling: {
				tools: "unknown",
				vision: "unknown",
				reasoning: "unknown",
				streaming: "unknown",
				contextTokens: null,
			},
		};
		const { wrapper } = await mountView("/providers/azure-openai", [
			azureDescriptor,
		]);

		expect(wrapper.findAll('[data-testid="connection-item"]')).toHaveLength(2);
		expect(wrapper.find('[data-testid="add-connection-apikey"]').exists()).toBe(
			true,
		);
		expect(wrapper.find('[data-testid="add-connection-oauth"]').exists()).toBe(
			true,
		);

		await wrapper.get('[data-testid="add-connection-apikey"]').trigger("click");
		const dialogs = wrapper.findAllComponents({ name: "AddProviderDialog" });
		expect(dialogs[0]?.props("open")).toBe(true);
		expect(dialogs[0]?.props("authType")).toBe("apikey");

		await wrapper.get('[data-testid="add-connection-oauth"]').trigger("click");
		expect(dialogs[0]?.props("authType")).toBe("oauth");
	});

	it("keeps Azure add options explicit when the detail view has no connections", async () => {
		const azureDescriptor: ProviderDescriptorResponse = {
			id: "azure-openai" as ProviderDescriptorResponse["id"],
			label: "Azure OpenAI",
			category: "oauth",
			protocol: "openAiChat",
			authKinds: ["apiKey", "oauth"],
			supportsOAuth: true,
			iconKey: "azure-openai",
			capabilityCeiling: {
				tools: "unknown",
				vision: "unknown",
				reasoning: "unknown",
				streaming: "unknown",
				contextTokens: null,
			},
		};
		const { wrapper } = await mountView("/providers/azure-openai", [
			azureDescriptor,
		]);

		expect(wrapper.find('[data-testid="provider-empty-state"]').exists()).toBe(
			true,
		);
		expect(
			wrapper.findAll('[data-testid="add-connection-apikey"]'),
		).toHaveLength(1);
		expect(
			wrapper.findAll('[data-testid="add-connection-oauth"]'),
		).toHaveLength(1);

		await wrapper.get('[data-testid="add-connection-oauth"]').trigger("click");
		const dialog = wrapper.findComponent({ name: "AddProviderDialog" });
		expect(dialog.props("providerKind")).toBe("azure-openai");
	});

	it("renders CodexAccountsSection for openai-codex and starts linking from the header button", async () => {
		codexSectionStart.mockClear();
		const codexDescriptor: ProviderDescriptorResponse = {
			id: "openai-codex" as ProviderDescriptorResponse["id"],
			label: "OpenAI Codex",
			category: "oauth",
			protocol: "openAiChat",
			authKinds: ["apiKey"],
			supportsOAuth: false,
			iconKey: "openai",
			capabilityCeiling: {
				tools: "unknown",
				vision: "unknown",
				reasoning: "unknown",
				streaming: "unknown",
				contextTokens: null,
			},
		};
		const { wrapper, router } = await mountView("/providers/openai-codex", [
			codexDescriptor,
		]);

		expect(
			wrapper.find('[data-testid="codex-accounts-section"]').exists(),
		).toBe(true);
		expect(wrapper.find('[data-testid="provider-empty-state"]').exists()).toBe(
			false,
		);
		expect(wrapper.text()).toContain("1 linked account");

		await wrapper.get('[data-testid="add-connection"]').trigger("click");
		expect(codexSectionStart).toHaveBeenCalledOnce();
		expect(router.currentRoute.value.name).toBe("Provider Details");
	});

	it("renders the title as an external link with correct href for openai", async () => {
		const { wrapper } = await mountView("/providers/openai");
		const link = wrapper.find('a[href^="https://"]');
		expect(link.exists()).toBe(true);
		expect(link.attributes("href")).toBe(
			"https://platform.openai.com/api-keys",
		);
		expect(link.attributes("target")).toBe("_blank");
		expect(link.attributes("rel")).toContain("noopener");
		expect(link.attributes("rel")).toContain("noreferrer");
	});

	it("announces the link opens in a new tab via aria-label", async () => {
		const { wrapper } = await mountView("/providers/ollama-cloud");
		const link = wrapper.find('a[href^="https://"]');
		expect(link.attributes("aria-label")).toBe(
			"Ollama Cloud — opens in new tab",
		);
	});

	it("renders a ProviderIcon in the detail header (Iconify svg for openai)", async () => {
		const { wrapper } = await mountView("/providers/openai");
		// openai uses the Iconify bundle path → renders an inline <svg>.
		// The component passes width=28 height=28 — find the svg with those attrs.
		const svg = wrapper.find('svg[width="28"]');
		expect(svg.exists()).toBe(true);
		expect(svg.attributes("height")).toBe("28");
	});

	it("redirects to /providers when the kind param is not in the catalog", async () => {
		const { router } = await mountView("/providers/not-a-real-kind");
		await flushPromises();
		expect(router.currentRoute.value.name).toBe("Providers");
	});

	it("refreshes the OAuth connection when the list item emits refresh", async () => {
		mockProvidersState.value = [{ id: "conn-1", providerKind: "openai" }];
		const { wrapper } = await mountView("/providers/openai");

		await wrapper.find('[data-testid="refresh-button"]').trigger("click");
		await flushPromises();

		expect(mockRefreshOAuth).toHaveBeenCalledWith("openai", "conn-1");
		expect(mockFetchProviders).toHaveBeenCalled();
	});

	it("tests the connection when list item emits test", async () => {
		mockProvidersState.value = [{ id: "conn-1", providerKind: "openai" }];
		const { wrapper } = await mountView("/providers/openai");

		await wrapper.find('[data-testid="test-button"]').trigger("click");
		await flushPromises();

		expect(mockTestConnection).toHaveBeenCalledWith("conn-1");
		expect(mockFetchProviders).toHaveBeenCalled();
	});

	it("deletes the connection after user confirms deletion", async () => {
		const confirmSpy = vi
			.spyOn(globalThis, "confirm")
			.mockReturnValueOnce(true);
		try {
			mockProvidersState.value = [{ id: "conn-1", providerKind: "openai" }];
			const { wrapper } = await mountView("/providers/openai");

			await wrapper.find('[data-testid="delete-button"]').trigger("click");
			await flushPromises();

			expect(mockRemoveConnection).toHaveBeenCalledWith("conn-1");
		} finally {
			confirmSpy.mockRestore();
		}
	});

	it("toggles the connection status when list item emits toggle", async () => {
		mockProvidersState.value = [
			{
				id: "conn-1",
				providerKind: "openai",
				updatedAt: "2026-01-01T00:00:00Z",
			},
		];
		const { wrapper } = await mountView("/providers/openai");

		await wrapper.find('[data-testid="toggle-button"]').trigger("click");
		await flushPromises();

		expect(mockUpdateConnection).toHaveBeenCalledWith("conn-1", {
			expectedUpdatedAt: "2026-01-01T00:00:00Z",
			isActive: false,
		});
	});

	it("renders translated provider name when displayNameKey is present, and falls back to descriptor label", async () => {
		const customDescriptors: ProviderDescriptorResponse[] = [
			{
				id: "custom-provider" as unknown as ProviderDescriptorResponse["id"],
				label: "Fallback Label",
				category: "other",
				protocol: "openAiChat",
				authKinds: ["apiKey"],
				supportsOAuth: false,
				iconKey: "custom",
				capabilityCeiling: {
					tools: "unknown",
					vision: "unknown",
					reasoning: "unknown",
					streaming: "unknown",
					contextTokens: null,
				},
			},
		];
		const { wrapper } = await mountView(
			"/providers/custom-provider",
			customDescriptors,
		);
		expect(wrapper.text()).toContain("Fallback Label");
	});

	it("renders loading state while descriptors are loading and entry is not yet resolved", async () => {
		const { descriptors, loading } = useProviderDescriptors();
		descriptors.value = [];
		loading.value = true;
		const router = buildRouter("/providers/openai");
		await router.isReady();
		const wrapper = mount(ProviderDetailsView, {
			global: {
				plugins: [router, i18n],
			},
		});
		expect(wrapper.find('[data-testid="loading"]').exists()).toBe(true);
		loading.value = false;
	});

	it("renders error banner with retry when descriptor fetch rejects", async () => {
		const { descriptors } = useProviderDescriptors();
		descriptors.value = [];
		const apiSpy = vi
			.spyOn(useApi(), "getProviderDescriptors")
			.mockRejectedValue(new Error("Network connection dropped"));

		const router = buildRouter("/providers/openai");
		await router.isReady();
		const wrapper = mount(ProviderDetailsView, {
			global: {
				plugins: [router, i18n],
			},
		});
		await flushPromises();

		expect(wrapper.find('[data-testid="error-banner"]').exists()).toBe(true);

		apiSpy.mockResolvedValueOnce([
			{
				id: "openai" as ProviderDescriptorResponse["id"],
				label: "OpenAI",
				category: "api-key",
				protocol: "openAiChat",
				authKinds: ["apiKey"],
				supportsOAuth: false,
				iconKey: "openai",
				capabilityCeiling: {
					tools: "supported",
					vision: "unsupported",
					reasoning: "unsupported",
					streaming: "supported",
					contextTokens: null,
				},
			},
		]);

		await wrapper.find('[data-testid="retry-button"]').trigger("click");
		await flushPromises();

		expect(apiSpy).toHaveBeenCalledTimes(2);
	});

	it("filters connections by status and search query, tests all, and toggles the provider", async () => {
		mockTestConnection.mockClear();
		mockSetKindActive.mockClear();
		mockProvidersState.value = [
			{
				id: "conn-ok",
				providerKind: "openai",
				providerRuntimeId: "openai-primary",
				name: "Primary Key",
				priority: 1,
				isActive: true,
				testStatus: { status: "active" },
				updatedAt: "2026-01-01T00:00:00Z",
			},
			{
				id: "conn-err",
				providerKind: "openai",
				providerRuntimeId: "openai-backup",
				name: "Backup Key",
				priority: 2,
				isActive: true,
				testStatus: { status: "unhealthy" },
				updatedAt: "2026-01-01T00:00:00Z",
			},
			{
				id: "conn-off",
				providerKind: "openai",
				providerRuntimeId: "openai-staging",
				name: "Staging Key",
				priority: 3,
				isActive: false,
				testStatus: { status: "neverTested" },
				updatedAt: "2026-01-01T00:00:00Z",
			},
		];

		const { wrapper } = await mountView("/providers/openai");
		expect(wrapper.findAll('[data-testid="connection-item"]')).toHaveLength(3);
		expect(
			wrapper.get('[data-testid="provider-details-failed-badge"]').text(),
		).toContain("1 failed");

		// Filter to Error status
		await wrapper
			.get('[data-testid="connections-filter-error"]')
			.trigger("click");
		expect(wrapper.findAll('[data-testid="connection-item"]')).toHaveLength(1);

		// Filter to Disabled status
		await wrapper
			.get('[data-testid="connections-filter-disabled"]')
			.trigger("click");
		expect(wrapper.findAll('[data-testid="connection-item"]')).toHaveLength(1);

		// Reset to All and search by name
		await wrapper
			.get('[data-testid="connections-filter-all"]')
			.trigger("click");
		await wrapper.get('[data-testid="connections-search"]').setValue("primary");
		expect(wrapper.findAll('[data-testid="connection-item"]')).toHaveLength(1);

		// Test All tests every connection of this kind
		await wrapper.get('[data-testid="test-all-connections"]').trigger("click");
		await flushPromises();
		expect(mockTestConnection).toHaveBeenCalledTimes(3);

		// Provider-level toggle calls setKindActive
		await wrapper
			.get('[data-testid="provider-details-toggle"]')
			.trigger("click");
		await flushPromises();
		expect(mockSetKindActive).toHaveBeenCalledWith("openai", false);
	});

	it("renders an h1 wrapping the external brand link when entry.brandUrl is set", async () => {
		const { wrapper } = await mountView("/providers/openai");
		const headings = wrapper.findAll("h1");
		expect(headings).toHaveLength(1);
		const brandLink = headings[0].find("a[target='_blank']");
		expect(brandLink.exists()).toBe(true);
		expect(brandLink.text()).toContain("OpenAI");
	});
});

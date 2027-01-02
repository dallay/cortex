import { flushPromises, mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { reactive } from "vue";
import { createI18n } from "vue-i18n";
import { PlaygroundApiError } from "@/lib/api";
import en from "@/locales/en.json";
import PlaygroundView from "./PlaygroundView.vue";

const mockRoute = reactive<{ query: Record<string, string> }>({ query: {} });
const mockGetProviders = vi.fn();
const mockGetAvailableModels = vi.fn();
const mockGetCombos = vi.fn();
const mockGetComboAliases = vi.fn();
const mockGetApiKeys = vi.fn();
const mockPlaygroundChat = vi.fn();
const mockPlaygroundChatStream = vi.fn();

vi.mock("vue-router", () => ({
	useRoute: () => mockRoute,
}));

vi.mock("@/lib/api", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@/lib/api")>();
	return {
		...actual,
		useApi: () => ({
			getProviders: mockGetProviders,
			getAvailableModels: mockGetAvailableModels,
			getCombos: mockGetCombos,
			getComboAliases: mockGetComboAliases,
			getApiKeys: mockGetApiKeys,
			playgroundChat: mockPlaygroundChat,
			playgroundChatStream: mockPlaygroundChatStream,
		}),
	};
});

function mountPlayground() {
	const i18n = createI18n({
		legacy: false,
		locale: "en",
		messages: { en },
	});
	return mount(PlaygroundView, {
		global: { plugins: [i18n] },
	});
}

describe("PlaygroundView", () => {
	beforeEach(() => {
		mockRoute.query = {};
		mockGetProviders.mockReset().mockResolvedValue([
			{
				id: "prov-1",
				providerKind: "openai",
				providerRuntimeId: "openai",
				authType: "apiKey",
				name: "OpenAI Primary",
				priority: 1,
				isActive: true,
				config: { maxConcurrent: 4 },
				testStatus: { status: "connected" },
				createdAt: "2026-01-01T00:00:00Z",
				updatedAt: "2026-01-01T00:00:00Z",
			},
		]);
		mockGetAvailableModels.mockReset().mockResolvedValue({
			models: [
				{
					providerId: "prov-1",
					providerName: "OpenAI Primary",
					providerKind: "openai",
					models: ["gpt-4o-mini"],
				},
			],
		});
		mockGetCombos.mockReset().mockResolvedValue({
			combos: [
				{
					id: "combo-1",
					name: "Fast Fallback",
					strategy: "priority",
					steps: [],
					createdAt: "2026-01-01T00:00:00Z",
					updatedAt: "2026-01-01T00:00:00Z",
				},
			],
		});
		mockGetComboAliases
			.mockReset()
			.mockResolvedValue([{ alias: "rook/fast", comboId: "combo-1" }]);
		mockGetApiKeys.mockReset().mockResolvedValue({
			keys: [
				{
					id: "key-1",
					label: "CI Agent",
					keyPrefix: "rk_ci12",
					scopes: ["chat:write"],
					tier: "enterprise",
					isActive: true,
					revokedAt: null,
					expiresAt: null,
					createdAt: "2026-01-01T00:00:00Z",
					lastUsedAt: null,
					allowedModels: ["gpt-4o-mini"],
					allowedProviders: [],
					spendingBudget: null,
				},
			],
			pagination: { total: 1, limit: 100, offset: 0 },
		});
		mockPlaygroundChat.mockReset();
		mockPlaygroundChatStream.mockReset();
	});

	it("preselects model and apiKeyId from route query and streams a response", async () => {
		mockRoute.query = { model: "rook/fast", apiKeyId: "key-1" };
		mockPlaygroundChatStream.mockImplementation(async (_payload, callbacks) => {
			callbacks.onDelta("Hello ");
			callbacks.onDelta("world!");
			return {
				status: 200,
				latencyMs: 84,
				model: "gpt-4o-mini",
				usage: { prompt_tokens: 10, completion_tokens: 4, total_tokens: 14 },
			};
		});

		const wrapper = mountPlayground();
		await flushPromises();

		expect(
			(
				wrapper.get('[data-testid="playground-target-select"]')
					.element as HTMLSelectElement
			).value,
		).toBe("rook/fast");
		expect(
			(
				wrapper.get('[data-testid="playground-api-key-select"]')
					.element as HTMLSelectElement
			).value,
		).toBe("key-1");

		await wrapper
			.get('[data-testid="playground-prompt-input"]')
			.setValue("Say hi");
		await wrapper.get('[data-testid="playground-send"]').trigger("click");
		await flushPromises();

		expect(mockPlaygroundChatStream).toHaveBeenCalledOnce();
		expect(mockPlaygroundChatStream.mock.calls[0]?.[0]).toMatchObject({
			model: "rook/fast",
			apiKeyId: "key-1",
			messages: [{ role: "user", content: "Say hi" }],
		});
		expect(wrapper.get('[data-testid="playground-output"]').text()).toBe(
			"Hello world!",
		);
		expect(wrapper.get('[data-testid="playground-status-badge"]').text()).toBe(
			"HTTP 200",
		);
		expect(wrapper.get('[data-testid="playground-latency"]').text()).toBe(
			"84 ms",
		);
		expect(
			wrapper.get('[data-testid="playground-resolved-model"]').text(),
		).toBe("gpt-4o-mini");
		expect(wrapper.get('[data-testid="playground-tokens"]').text()).toContain(
			"10 / 4 (14)",
		);
	});

	it("surfaces API key policy denials clearly", async () => {
		mockRoute.query = { model: "openai/gpt-4o-mini", apiKeyId: "key-1" };
		mockPlaygroundChatStream.mockRejectedValue(
			new PlaygroundApiError(
				403,
				"The requested model or provider is not allowed.",
				"model_not_allowed",
				19,
			),
		);

		const wrapper = mountPlayground();
		await flushPromises();

		await wrapper
			.get('[data-testid="playground-prompt-input"]')
			.setValue("Test restriction");
		await wrapper.get('[data-testid="playground-send"]').trigger("click");
		await flushPromises();

		const errorEl = wrapper.get('[data-testid="playground-error"]');
		expect(errorEl.text()).toContain("model_not_allowed");
		expect(errorEl.text()).toContain(
			"The requested model or provider is not allowed.",
		);
		expect(wrapper.get('[data-testid="playground-status-badge"]').text()).toBe(
			"HTTP 403",
		);
	});

	it("displays an actionable error banner with retry when initial fetches fail", async () => {
		const consoleErrorSpy = vi
			.spyOn(console, "error")
			.mockImplementation(() => {});
		mockGetAvailableModels.mockRejectedValueOnce(
			new Error("Models endpoint unavailable"),
		);
		mockGetCombos.mockRejectedValueOnce(new Error("Combos failed"));
		mockGetApiKeys.mockRejectedValueOnce(new Error("API keys failed"));

		const wrapper = mountPlayground();
		await flushPromises();

		const banner = wrapper.get('[data-testid="playground-load-error"]');
		expect(banner.text()).toContain("Models endpoint unavailable");
		expect(banner.text()).toContain("Combos failed");
		expect(banner.text()).toContain("API keys failed");
		expect(
			wrapper.find('[data-testid="playground-empty-targets"]').exists(),
		).toBe(false);

		await wrapper.get('[data-testid="error-banner-retry"]').trigger("click");
		await flushPromises();

		expect(mockGetAvailableModels).toHaveBeenCalledTimes(2);
		expect(mockGetCombos).toHaveBeenCalledTimes(2);
		expect(mockGetApiKeys).toHaveBeenCalledTimes(2);
		expect(wrapper.find('[data-testid="playground-load-error"]').exists()).toBe(
			false,
		);

		consoleErrorSpy.mockRestore();
	});

	it("shows empty-state guidance with a link to /dashboard/providers when no models or combos exist", async () => {
		mockGetProviders.mockResolvedValue([]);
		mockGetAvailableModels.mockResolvedValue({ models: [] });
		mockGetCombos.mockResolvedValue({ combos: [] });

		const wrapper = mountPlayground();
		await flushPromises();

		expect(wrapper.find('[data-testid="playground-load-error"]').exists()).toBe(
			false,
		);
		const emptyState = wrapper.get('[data-testid="playground-empty-targets"]');
		expect(emptyState.text()).toContain(en.playground.noTargetsTitle);
		const providersLink = wrapper.get(
			'[data-testid="playground-providers-link"]',
		);
		expect(providersLink.attributes("href")).toBe("/dashboard/providers");
		expect(
			(
				wrapper.get('[data-testid="playground-send"]')
					.element as HTMLButtonElement
			).disabled,
		).toBe(true);
	});

	it("announces streaming status and metadata politely while setting aria-busy on output without aria-live", async () => {
		let resolveStream:
			| ((value: {
					status: number;
					latencyMs: number;
					model: string;
					usage: {
						prompt_tokens: number;
						completion_tokens: number;
						total_tokens: number;
					};
			  }) => void)
			| undefined;
		mockPlaygroundChatStream.mockImplementation(
			() =>
				new Promise((resolve) => {
					resolveStream = resolve;
				}),
		);

		const wrapper = mountPlayground();
		await flushPromises();

		const output = wrapper.get('[data-testid="playground-output"]');
		const metadata = wrapper.get('[data-testid="playground-metadata"]');
		const statusRegions = wrapper.findAll('[role="status"]');
		const streamingStatus = statusRegions.find((node) =>
			node.text().includes(en.playground.responseDescription),
		);

		expect(streamingStatus).toBeDefined();
		expect(streamingStatus?.attributes("aria-live")).toBe("polite");
		expect(output.attributes("aria-busy")).toBe("false");
		expect(output.attributes("aria-live")).toBeUndefined();
		expect(metadata.attributes("role")).toBe("status");
		expect(metadata.attributes("aria-live")).toBe("polite");

		await wrapper
			.get('[data-testid="playground-prompt-input"]')
			.setValue("Stream test");
		await wrapper.get('[data-testid="playground-send"]').trigger("click");
		await flushPromises();

		expect(output.attributes("aria-busy")).toBe("true");
		expect(streamingStatus?.text()).toBe(en.playground.streamingStatus);

		resolveStream?.({
			status: 200,
			latencyMs: 55,
			model: "gpt-4o-mini",
			usage: { prompt_tokens: 4, completion_tokens: 6, total_tokens: 10 },
		});
		await flushPromises();

		expect(output.attributes("aria-busy")).toBe("false");
		expect(streamingStatus?.text()).toBe(en.playground.responseDescription);
		expect(metadata.text()).toContain("HTTP 200");
	});
});

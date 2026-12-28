import { flushPromises, mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import { createMemoryHistory, createRouter } from "vue-router";
import en from "@/locales/en.json";
import PlaygroundView from "./PlaygroundView.vue";

const apiMock = vi.hoisted(() => ({
	getProviders: vi.fn(),
	getAvailableModels: vi.fn(),
	getCombos: vi.fn(),
	getComboAliases: vi.fn(),
	getApiKeys: vi.fn(),
	sendPlaygroundChat: vi.fn(),
}));

vi.mock("@/lib/api", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@/lib/api")>();
	return { ...actual, useApi: () => apiMock };
});

function makeI18n() {
	return createI18n({
		legacy: false,
		locale: "en",
		messages: { en },
	});
}

async function mountPlayground(initialPath = "/playground") {
	const router = createRouter({
		history: createMemoryHistory(),
		routes: [
			{
				path: "/playground",
				name: "Playground",
				component: PlaygroundView,
			},
		],
	});
	await router.push(initialPath);
	await router.isReady();

	const wrapper = mount(PlaygroundView, {
		global: {
			plugins: [makeI18n(), router],
		},
	});
	await flushPromises();
	return { wrapper, router };
}

describe("PlaygroundView", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		apiMock.getProviders.mockResolvedValue([
			{
				id: "conn-1",
				providerKind: "openai",
				providerRuntimeId: "openai",
				authType: "apiKey",
				name: "OpenAI Primary",
				priority: 1,
				isActive: true,
				config: { maxConcurrent: 10 },
				testStatus: { status: "connected" },
				createdAt: "2026-01-01T00:00:00Z",
				updatedAt: "2026-01-01T00:00:00Z",
			},
		]);
		apiMock.getAvailableModels.mockResolvedValue({
			models: [
				{
					providerId: "conn-1",
					providerName: "OpenAI Primary",
					providerKind: "openai",
					models: ["gpt-4o", "gpt-4o-mini"],
				},
			],
		});
		apiMock.getCombos.mockResolvedValue({
			combos: [
				{
					id: "combo-1",
					name: "Production fallback",
					strategy: "priority",
					steps: [
						{
							providerId: "conn-1",
							model: "gpt-4o",
							connectionId: null,
							priority: 1,
						},
					],
					createdAt: "2026-01-01T00:00:00Z",
					updatedAt: "2026-01-01T00:00:00Z",
				},
			],
		});
		apiMock.getComboAliases.mockResolvedValue([
			{ alias: "rook/prod", comboId: "combo-1" },
		]);
		apiMock.getApiKeys.mockResolvedValue({
			keys: [
				{
					id: "key-123",
					label: "CI Bot",
					keyPrefix: "rk_live_ab",
					scopes: ["chat:write"],
					tier: "free",
					isActive: true,
					revokedAt: null,
					expiresAt: null,
					createdAt: "2026-01-01T00:00:00Z",
					lastUsedAt: null,
					allowedModels: ["gpt-4o"],
					allowedProviders: ["openai"],
					spendingBudget: null,
				},
			],
			pagination: { total: 1, limit: 100, offset: 0 },
		});
	});

	it("preselects model and apiKeyId from query parameters", async () => {
		const { wrapper } = await mountPlayground(
			"/playground?model=rook/prod&apiKeyId=key-123",
		);

		const targetSelect = wrapper.get(
			'[data-testid="playground-target-select"]',
		);
		const keySelect = wrapper.get('[data-testid="playground-api-key-select"]');

		expect((targetSelect.element as HTMLSelectElement).value).toBe("rook/prod");
		expect((keySelect.element as HTMLSelectElement).value).toBe("key-123");
		expect(
			wrapper.find('[data-testid="playground-api-key-summary"]').exists(),
		).toBe(true);
	});

	it("streams SSE chunks and displays metadata footer", async () => {
		const encoder = new TextEncoder();
		const sseBody = new ReadableStream<Uint8Array>({
			start(controller) {
				controller.enqueue(
					encoder.encode(
						'data: {"model":"gpt-4o","choices":[{"delta":{"content":"Hello "}}]}\n\n',
					),
				);
				controller.enqueue(
					encoder.encode(
						'data: {"model":"gpt-4o","choices":[{"delta":{"content":"world!"}}],"usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}}\n\n',
					),
				);
				controller.enqueue(encoder.encode("data: [DONE]\n\n"));
				controller.close();
			},
		});
		apiMock.sendPlaygroundChat.mockResolvedValue(
			new Response(sseBody, {
				status: 200,
				headers: { "Content-Type": "text/event-stream" },
			}),
		);

		const { wrapper } = await mountPlayground(
			"/playground?model=gpt-4o&apiKeyId=key-123",
		);

		await wrapper
			.get('[data-testid="playground-message-input"]')
			.setValue("Say hi");
		await wrapper.get('[data-testid="playground-send"]').trigger("click");
		await flushPromises();

		expect(apiMock.sendPlaygroundChat).toHaveBeenCalledWith(
			expect.objectContaining({
				model: "gpt-4o",
				apiKeyId: "key-123",
				stream: true,
				messages: [{ role: "user", content: "Say hi" }],
			}),
			expect.any(AbortSignal),
		);
		expect(wrapper.get('[data-testid="playground-response"]').text()).toContain(
			"Hello world!",
		);
		expect(
			wrapper.get('[data-testid="playground-status-badge"]').text(),
		).toContain("HTTP 200");
		expect(
			wrapper.get('[data-testid="playground-resolved-model"]').text(),
		).toBe("gpt-4o");
		expect(wrapper.get('[data-testid="playground-usage"]').text()).toContain(
			"6 total",
		);
	});

	it("surfaces policy denial errors clearly when API key restriction rejects a model", async () => {
		apiMock.sendPlaygroundChat.mockResolvedValue(
			new Response(
				JSON.stringify({
					error: {
						type: "invalid_request_error",
						code: "model_not_allowed",
						message: "The requested model or provider is not allowed.",
					},
				}),
				{
					status: 403,
					headers: { "Content-Type": "application/json" },
				},
			),
		);

		const { wrapper } = await mountPlayground(
			"/playground?model=gpt-4o-mini&apiKeyId=key-123",
		);

		await wrapper
			.get('[data-testid="playground-stream-toggle"]')
			.setValue(false);
		await wrapper
			.get('[data-testid="playground-message-input"]')
			.setValue("Blocked prompt");
		await wrapper.get('[data-testid="playground-send"]').trigger("click");
		await flushPromises();

		const alert = wrapper.get('[data-testid="playground-error"]');
		expect(alert.text()).toContain("model_not_allowed");
		expect(alert.text()).toContain(
			"The requested model or provider is not allowed.",
		);
		expect(
			wrapper.get('[data-testid="playground-status-badge"]').text(),
		).toContain("HTTP 403");
	});
});

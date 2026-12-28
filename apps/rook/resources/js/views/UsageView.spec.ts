import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import UsageView from "./UsageView.vue";

const getUsage = vi.fn();
const getUsageSummary = vi.fn();
const getUsageCost = vi.fn();
vi.mock("@/lib/api", () => ({
	useApi: () => ({ getUsage, getUsageSummary, getUsageCost }),
}));

const i18n = createI18n({ legacy: false, locale: "en", messages: { en } });

const fullUsageEntry = {
	request_id: "req-detail-123",
	provider: "anthropic",
	model: "claude-sonnet-4-5",
	status: "rate_limited",
	requested_tier: "pro",
	api_key_id: "key-abc-123",
	connection_id: "550e8400-e29b-41d4-a716-446655440000",
	tokens_prompt: 1200,
	tokens_completion: 450,
	tokens_cache_read: 300,
	tokens_cache_creation: 150,
	tokens_reasoning: 80,
	ttft_ms: 95,
	latency_ms: 640,
	cost_usd: 0.0125,
	timestamp: "2026-12-15T12:30:00Z",
};

describe("UsageView", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		document.body.innerHTML = "";
		getUsage.mockResolvedValue({ entries: [], total: 0 });
		getUsageSummary.mockResolvedValue({
			total_requests: 0,
			total_prompt_tokens: 0,
			total_completion_tokens: 0,
			avg_latency_ms: 0,
		});
		getUsageCost.mockResolvedValue({
			total_cost_usd: 0,
			known_cost_entries: 0,
			unknown_cost_entries: 0,
			by_provider: {},
			by_model: {},
			by_api_key: {},
		});
	});

	afterEach(() => {
		vi.useRealTimers();
		document.body.innerHTML = "";
	});

	it("associates labels with each usage filter input", async () => {
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();

		for (const id of [
			"usage-provider",
			"usage-model",
			"usage-api-key",
			"usage-status",
			"usage-start",
			"usage-end",
			"usage-connection-id",
		]) {
			expect(wrapper.get(`#${id}`).attributes("id")).toBe(id);
			expect(wrapper.find(`label[for="${id}"]`).exists()).toBe(true);
		}
	});

	it("renders usage and cost without inventing a cost when there is no data", async () => {
		getUsageCost.mockResolvedValueOnce({
			total_cost_usd: 0,
			known_cost_entries: 0,
			unknown_cost_entries: 0,
			by_provider: {},
			by_model: {},
			by_api_key: {},
		});
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("No usage data");
		expect(wrapper.text()).toContain("Estimated cost");
		expect(wrapper.text()).toContain("No usage data");
		expect(wrapper.text()).not.toContain("$0.00");
	});

	it("shows aggregated cost when records include known costs", async () => {
		getUsageCost.mockResolvedValueOnce({
			total_cost_usd: 3.25,
			known_cost_entries: 2,
			unknown_cost_entries: 1,
			by_provider: { openai: 3.25 },
			by_model: { "gpt-4o": 3.25 },
			by_api_key: {},
		});
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("$3.25");
		expect(wrapper.text()).toContain("1 cost unknown");
	});

	it("renders recorded request usage and reports unknown estimated costs", async () => {
		getUsage.mockResolvedValueOnce({
			entries: [
				{
					request_id: "req-s04-dashboard",
					provider: "openai",
					model: "o1-preview",
					status: "success",
					requested_tier: "free",
					api_key_id: "key-s04-dashboard",
					connection_id: null,
					tokens_prompt: 7,
					tokens_completion: 3,
					tokens_cache_read: null,
					tokens_cache_creation: null,
					tokens_reasoning: null,
					ttft_ms: 120,
					latency_ms: 250,
					cost_usd: null,
					timestamp: "2026-12-15T12:00:00Z",
				},
			],
			total: 1,
		});
		getUsageSummary.mockResolvedValueOnce({
			total_requests: 1,
			total_prompt_tokens: 7,
			total_completion_tokens: 3,
			total_cache_read_tokens: 0,
			total_cache_creation_tokens: 0,
			total_reasoning_tokens: 0,
			avg_ttft_ms: 120,
			avg_latency_ms: 250,
		});
		getUsageCost.mockResolvedValueOnce({
			total_cost_usd: 0,
			known_cost_entries: 0,
			unknown_cost_entries: 1,
			by_provider: {},
			by_model: {},
			by_api_key: {},
		});

		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();

		const row = wrapper.get("tbody tr");
		expect(row.text()).toContain("o1-preview");
		expect(row.text()).toContain("success");
		expect(row.text()).toContain("10");
		expect(wrapper.text()).toContain("All matching costs are unknown");
	});

	it("applies provider, model, API key, and date filters", async () => {
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();
		for (const id of [
			"usage-provider",
			"usage-model",
			"usage-api-key",
			"usage-start",
			"usage-end",
		]) {
			expect(wrapper.find(`label[for="${id}"]`).exists()).toBe(true);
			expect(wrapper.find(`#${id}`).exists()).toBe(true);
		}
		await wrapper.findAll("input")[0]?.setValue("openai");
		await wrapper.findAll("input")[1]?.setValue("gpt-4o");
		await wrapper.findAll("input")[2]?.setValue("key-1");
		await wrapper.findAll("input")[3]?.setValue("2026-10-01T00:00");
		await wrapper.findAll("input")[4]?.setValue("2026-10-24T00:00");
		await wrapper.find("form").trigger("submit");
		await flushPromises();
		expect(getUsage).toHaveBeenLastCalledWith(
			expect.objectContaining({
				provider: "openai",
				model: "gpt-4o",
				apiKeyId: "key-1",
				offset: 0,
				limit: 25,
			}),
		);
	});

	it("submits status and trimmed connectionId filters and omits empty values", async () => {
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();

		const statusOptions = wrapper
			.findAll("#usage-status option")
			.map((option) => option.attributes("value"));
		expect(statusOptions).toEqual([
			"",
			"success",
			"failure",
			"rate_limited",
			"timeout",
		]);

		await wrapper.get("#usage-status").setValue("rate_limited");
		await wrapper
			.get("#usage-connection-id")
			.setValue("  550e8400-e29b-41d4-a716-446655440000  ");
		await wrapper.find("form").trigger("submit");
		await flushPromises();

		expect(getUsage).toHaveBeenLastCalledWith(
			expect.objectContaining({
				status: "rate_limited",
				connectionId: "550e8400-e29b-41d4-a716-446655440000",
				offset: 0,
				limit: 25,
			}),
		);

		await wrapper.get("#usage-status").setValue("");
		await wrapper.get("#usage-connection-id").setValue("   ");
		await wrapper.find("form").trigger("submit");
		await flushPromises();

		expect(getUsage).toHaveBeenLastCalledWith(
			expect.objectContaining({
				status: undefined,
				connectionId: undefined,
			}),
		);
	});

	it("surfaces backend INVALID_CONNECTION_ID errors in ErrorBanner", async () => {
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();

		getUsage.mockRejectedValueOnce(
			new Error(
				"API Error 400: INVALID_CONNECTION_ID: Invalid connection ID format (expected UUID)",
			),
		);
		await wrapper.get("#usage-connection-id").setValue("not-a-uuid");
		await wrapper.find("form").trigger("submit");
		await flushPromises();

		const alert = wrapper.find('[role="alert"]');
		expect(alert.exists()).toBe(true);
		expect(alert.text()).toContain("INVALID_CONNECTION_ID");
	});

	it.each([
		["1h", 60 * 60 * 1000],
		["24h", 24 * 60 * 60 * 1000],
		["7d", 7 * 24 * 60 * 60 * 1000],
		["30d", 30 * 24 * 60 * 60 * 1000],
	])(
		"applies %s time preset and passes status and connectionId",
		async (preset, expectedDiffMs) => {
			vi.useFakeTimers();
			vi.setSystemTime(new Date("2026-12-15T12:00:00Z"));

			const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
			await flushPromises();

			await wrapper.get("#usage-status").setValue("failure");
			await wrapper
				.get("#usage-connection-id")
				.setValue(" 550e8400-e29b-41d4-a716-446655440000 ");

			await wrapper.get(`button[data-preset="${preset}"]`).trigger("click");
			await flushPromises();

			const startInput = wrapper.get("#usage-start")
				.element as HTMLInputElement;
			const endInput = wrapper.get("#usage-end").element as HTMLInputElement;
			expect(startInput.value).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/);
			expect(endInput.value).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/);

			const lastQuery = getUsage.mock.calls.at(-1)?.[0];
			expect(lastQuery).toMatchObject({
				status: "failure",
				connectionId: "550e8400-e29b-41d4-a716-446655440000",
				offset: 0,
				limit: 25,
			});
			expect(lastQuery.start).toBeDefined();
			expect(lastQuery.end).toBeDefined();
			const diffMs =
				new Date(lastQuery.end).getTime() - new Date(lastQuery.start).getTime();
			expect(diffMs).toBe(expectedDiffMs);
		},
	);

	it("opens the request detail drawer on row click and renders all telemetry fields", async () => {
		getUsage.mockResolvedValueOnce({ entries: [fullUsageEntry], total: 1 });
		const wrapper = mount(UsageView, {
			attachTo: document.body,
			global: { plugins: [i18n] },
		});
		await flushPromises();

		expect(
			document.body.querySelector('[data-slot="sheet-content"]'),
		).toBeNull();

		await wrapper.get("tbody tr").trigger("click");
		await flushPromises();

		const sheet = document.body.querySelector('[data-slot="sheet-content"]');
		expect(sheet).not.toBeNull();
		expect(sheet?.textContent).toContain("Request details");
		expect(sheet?.textContent).toContain(fullUsageEntry.request_id);
		expect(
			sheet?.querySelector('button[aria-label="Copy to clipboard"]'),
		).not.toBeNull();
		expect(sheet?.querySelector('[data-field="ttft_ms"]')?.textContent).toBe(
			"95 ms",
		);
		expect(sheet?.querySelector('[data-field="latency_ms"]')?.textContent).toBe(
			"640 ms",
		);
		expect(
			sheet?.querySelector('[data-field="tokens_prompt"]')?.textContent,
		).toBe((1200).toLocaleString());
		expect(
			sheet?.querySelector('[data-field="tokens_completion"]')?.textContent,
		).toBe("450");
		expect(
			sheet?.querySelector('[data-field="tokens_cache_read"]')?.textContent,
		).toBe("300");
		expect(
			sheet?.querySelector('[data-field="tokens_cache_creation"]')?.textContent,
		).toBe("150");
		expect(
			sheet?.querySelector('[data-field="tokens_reasoning"]')?.textContent,
		).toBe("80");
		expect(
			sheet?.querySelector('[data-field="requested_tier"]')?.textContent,
		).toBe("pro");
		expect(
			sheet?.querySelector('[data-field="api_key_id"]')?.textContent?.trim(),
		).toBe("key-abc-123");
		expect(
			sheet?.querySelector('[data-field="connection_id"]')?.textContent?.trim(),
		).toBe("550e8400-e29b-41d4-a716-446655440000");

		wrapper.unmount();
	});

	it("opens the detail drawer via keyboard Enter and Space on a row", async () => {
		getUsage.mockResolvedValue({ entries: [fullUsageEntry], total: 1 });
		const wrapper = mount(UsageView, {
			attachTo: document.body,
			global: { plugins: [i18n] },
		});
		await flushPromises();

		const row = wrapper.get("tbody tr");
		expect(row.attributes("tabindex")).toBe("0");

		await row.trigger("keydown.enter");
		await flushPromises();
		expect(
			document.body.querySelector('[data-slot="sheet-content"]'),
		).not.toBeNull();

		// Close by reloading filters, then reopen with Space
		await wrapper.find("form").trigger("submit");
		await flushPromises();
		expect(
			document.body.querySelector('[data-slot="sheet-content"]'),
		).toBeNull();

		await wrapper.get("tbody tr").trigger("keydown.space");
		await flushPromises();
		expect(
			document.body.querySelector('[data-slot="sheet-content"]'),
		).not.toBeNull();

		wrapper.unmount();
	});

	it("renders null-safe fallback placeholders for missing optional telemetry fields", async () => {
		getUsage.mockResolvedValueOnce({
			entries: [
				{
					request_id: "req-null-fields",
					provider: "openai",
					model: "gpt-4o-mini",
					status: "timeout",
					requested_tier: null,
					api_key_id: null,
					connection_id: null,
					tokens_prompt: null,
					tokens_completion: null,
					tokens_cache_read: null,
					tokens_cache_creation: null,
					tokens_reasoning: null,
					ttft_ms: null,
					latency_ms: 5000,
					cost_usd: null,
					timestamp: "2026-12-15T12:00:00Z",
				},
			],
			total: 1,
		});
		const wrapper = mount(UsageView, {
			attachTo: document.body,
			global: { plugins: [i18n] },
		});
		await flushPromises();

		await wrapper.get("tbody tr").trigger("click");
		await flushPromises();

		const sheet = document.body.querySelector('[data-slot="sheet-content"]');
		expect(sheet).not.toBeNull();
		for (const field of [
			"ttft_ms",
			"tokens_prompt",
			"tokens_completion",
			"tokens_cache_read",
			"tokens_cache_creation",
			"tokens_reasoning",
			"requested_tier",
			"api_key_id",
			"connection_id",
		]) {
			expect(
				sheet?.querySelector(`[data-field="${field}"]`)?.textContent?.trim(),
			).toBe("—");
		}
		expect(sheet?.querySelector('[data-field="latency_ms"]')?.textContent).toBe(
			"5000 ms",
		);

		wrapper.unmount();
	});

	it("closes the detail drawer when pagination loads new results", async () => {
		getUsage.mockResolvedValue({ entries: [fullUsageEntry], total: 50 });
		const wrapper = mount(UsageView, {
			attachTo: document.body,
			global: { plugins: [i18n] },
		});
		await flushPromises();

		await wrapper.get("tbody tr").trigger("click");
		await flushPromises();
		expect(
			document.body.querySelector('[data-slot="sheet-content"]'),
		).not.toBeNull();

		const nextButton = wrapper
			.findAll("button")
			.find((btn) => btn.text().includes("Next"));
		expect(nextButton).toBeDefined();
		await nextButton?.trigger("click");
		await flushPromises();

		expect(
			document.body.querySelector('[data-slot="sheet-content"]'),
		).toBeNull();

		wrapper.unmount();
	});

	it("treats unavailable usage recording as informational", async () => {
		getUsage.mockRejectedValueOnce(
			new Error("API Error 503: USAGE_RECORDER_UNAVAILABLE"),
		);
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("Usage recording is not available");
		expect(wrapper.find('[role="alert"]').exists()).toBe(false);
	});
});

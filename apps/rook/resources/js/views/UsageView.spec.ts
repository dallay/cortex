import { flushPromises, mount, type VueWrapper } from "@vue/test-utils";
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

describe("UsageView", () => {
	const mountedWrappers: VueWrapper[] = [];

	function mountView() {
		const wrapper = mount(UsageView, {
			attachTo: document.body,
			global: { plugins: [i18n] },
		});
		mountedWrappers.push(wrapper);
		return wrapper;
	}

	beforeEach(() => {
		vi.clearAllMocks();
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
		while (mountedWrappers.length > 0) {
			mountedWrappers.pop()?.unmount();
		}
		vi.useRealTimers();
	});

	it("associates labels with each usage filter input", async () => {
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();

		for (const id of [
			"usage-provider",
			"usage-model",
			"usage-api-key",
			"usage-start",
			"usage-end",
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

		const totalStatus = wrapper.get('[role="status"]');
		expect(totalStatus.attributes("aria-live")).toBe("polite");
		expect(totalStatus.attributes("aria-atomic")).toBe("true");
		expect(totalStatus.text()).toContain("1");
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

	it("treats unavailable usage recording as informational", async () => {
		getUsage.mockRejectedValueOnce(
			new Error("API Error 503: USAGE_RECORDER_UNAVAILABLE"),
		);
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("Usage recording is not available");
		expect(wrapper.find('[role="alert"]').exists()).toBe(false);
	});

	it("retries loading usage data when clicking Retry on ErrorBanner", async () => {
		getUsage.mockRejectedValueOnce(new Error("API Error 500: Internal error"));
		const wrapper = mount(UsageView, { global: { plugins: [i18n] } });
		await flushPromises();

		const retryBtn = wrapper.get('[data-testid="error-banner-retry"]');
		expect(retryBtn.text()).toBe(en.common.retry);

		await retryBtn.trigger("click");
		await flushPromises();

		expect(getUsage).toHaveBeenCalledTimes(2);
		expect(wrapper.find('[data-testid="error-banner-retry"]').exists()).toBe(
			false,
		);
	});

	it("associates labels with status and connectionId filters and submits trimmed values", async () => {
		const wrapper = mountView();
		await flushPromises();

		for (const id of ["usage-status", "usage-connection-id"]) {
			expect(wrapper.get(`#${id}`).attributes("id")).toBe(id);
			expect(wrapper.find(`label[for="${id}"]`).exists()).toBe(true);
		}

		await wrapper.get("#usage-status").setValue("rate_limited");
		await wrapper
			.get("#usage-connection-id")
			.setValue("  550e8400-e29b-41d4-a716-446655440000  ");
		await wrapper.get("form").trigger("submit");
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
		await wrapper.get("form").trigger("submit");
		await flushPromises();

		const lastQuery = getUsage.mock.calls.at(-1)?.[0];
		expect(lastQuery.status).toBeUndefined();
		expect(lastQuery.connectionId).toBeUndefined();
	});

	it("displays backend validation errors such as INVALID_CONNECTION_ID in ErrorBanner", async () => {
		const wrapper = mountView();
		await flushPromises();

		getUsage.mockRejectedValueOnce(
			new Error("API Error 400: INVALID_CONNECTION_ID"),
		);
		await wrapper.get("#usage-connection-id").setValue("not-a-uuid");
		await wrapper.get("form").trigger("submit");
		await flushPromises();

		expect(wrapper.get('[role="alert"]').text()).toContain(
			"INVALID_CONNECTION_ID",
		);
	});

	it.each([
		["1h", 60 * 60 * 1000],
		["24h", 24 * 60 * 60 * 1000],
		["7d", 7 * 24 * 60 * 60 * 1000],
		["30d", 30 * 24 * 60 * 60 * 1000],
	] as const)(
		"applies %s time preset and passes status and connectionId filters",
		async (preset, durationMs) => {
			vi.useFakeTimers();
			vi.setSystemTime(new Date("2026-12-20T15:30:00.000Z"));

			const wrapper = mountView();
			await flushPromises();

			await wrapper.get("#usage-status").setValue("failure");
			await wrapper
				.get("#usage-connection-id")
				.setValue("550e8400-e29b-41d4-a716-446655440000");

			await wrapper.get(`button[data-preset="${preset}"]`).trigger("click");
			await flushPromises();

			const startInput = wrapper.get("#usage-start")
				.element as HTMLInputElement;
			const endInput = wrapper.get("#usage-end").element as HTMLInputElement;
			expect(startInput.value).not.toBe("");
			expect(endInput.value).not.toBe("");

			const lastQuery = getUsage.mock.calls.at(-1)?.[0];
			expect(lastQuery).toEqual(
				expect.objectContaining({
					status: "failure",
					connectionId: "550e8400-e29b-41d4-a716-446655440000",
					offset: 0,
					limit: 25,
				}),
			);
			const diffMs =
				new Date(lastQuery.end).getTime() - new Date(lastQuery.start).getTime();
			expect(diffMs).toBe(durationMs);
		},
	);

	it("opens the request detail drawer on row click with full telemetry and CopyButton", async () => {
		getUsage.mockResolvedValueOnce({
			entries: [
				{
					request_id: "req-telemetry-full-001",
					provider: "anthropic",
					model: "claude-sonnet-4-5",
					status: "success",
					requested_tier: "pro",
					api_key_id: "key-prod-123",
					connection_id: "550e8400-e29b-41d4-a716-446655440000",
					tokens_prompt: 1200,
					tokens_completion: 450,
					tokens_cache_read: 300,
					tokens_cache_creation: 150,
					tokens_reasoning: 80,
					ttft_ms: 95,
					latency_ms: 840,
					cost_usd: 0.0125,
					timestamp: "2026-12-15T12:00:00Z",
				},
			],
			total: 1,
		});

		const wrapper = mountView();
		await flushPromises();

		await wrapper.get("tbody tr").trigger("click");
		await flushPromises();

		const sheet = document.body.querySelector('[data-slot="sheet-content"]');
		expect(sheet).not.toBeNull();
		const text = sheet?.textContent ?? "";
		expect(text).toContain("Request details");
		expect(text).toContain("req-telemetry-full-001");
		expect(text).toContain("95 ms");
		expect(text).toContain("840 ms");
		expect(text).toContain("1,200");
		expect(text).toContain("450");
		expect(text).toContain("300");
		expect(text).toContain("150");
		expect(text).toContain("80");
		expect(text).toContain("pro");
		expect(text).toContain("key-prod-123");
		expect(text).toContain("550e8400-e29b-41d4-a716-446655440000");

		const copyBtn = sheet?.querySelector(
			'button[aria-label="Copy to clipboard"]',
		);
		expect(copyBtn).not.toBeNull();
	});

	it("opens the detail drawer via keyboard and renders fallback placeholders for null fields", async () => {
		getUsage.mockResolvedValueOnce({
			entries: [
				{
					request_id: "req-null-fields-002",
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
					latency_ms: 30000,
					cost_usd: null,
					timestamp: "2026-12-15T12:05:00Z",
				},
			],
			total: 30,
		});

		const wrapper = mountView();
		await flushPromises();

		await wrapper.get("tbody tr").trigger("keydown.enter");
		await flushPromises();

		const sheet = document.body.querySelector('[data-slot="sheet-content"]');
		expect(sheet).not.toBeNull();
		const text = sheet?.textContent ?? "";
		expect(text).toContain("req-null-fields-002");
		expect(text).toContain("30000 ms");
		expect(text).toContain("—");

		// Submitting new filters closes the drawer and clears selection
		await wrapper.get("form").trigger("submit");
		await flushPromises();

		expect(
			document.body.querySelector('[data-slot="sheet-content"]'),
		).toBeNull();
	});

	it("opens the detail drawer via keyboard Space and closes it when pagination loads new results", async () => {
		getUsage.mockResolvedValue({
			entries: [
				{
					request_id: "req-pagination-003",
					provider: "anthropic",
					model: "claude-sonnet-4-5",
					status: "rate_limited",
					requested_tier: "pro",
					api_key_id: "key-abc-123",
					connection_id: "550e8400-e29b-41d4-a716-446655440000",
					tokens_prompt: 100,
					tokens_completion: 50,
					tokens_cache_read: null,
					tokens_cache_creation: null,
					tokens_reasoning: null,
					ttft_ms: 80,
					latency_ms: 300,
					cost_usd: 0.005,
					timestamp: "2026-12-15T12:10:00Z",
				},
			],
			total: 50,
		});

		const wrapper = mountView();
		await flushPromises();

		const row = wrapper.get("tbody tr");
		expect(row.attributes("tabindex")).toBe("0");

		await row.trigger("keydown.space");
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
	});
});

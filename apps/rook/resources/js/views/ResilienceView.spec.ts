import { flushPromises, mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import ResilienceView from "./ResilienceView.vue";

const getResilience = vi.fn();
const resetProviderResilience = vi.fn();

vi.mock("@/lib/api", () => ({
	useApi: () => ({ getResilience, resetProviderResilience }),
}));

const i18n = createI18n({ legacy: false, locale: "en", messages: { en } });

describe("ResilienceView", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		vi.stubGlobal(
			"confirm",
			vi.fn(() => true),
		);
		getResilience
			.mockResolvedValueOnce({
				circuit_states: [
					{
						provider: "primary-connection",
						failures: 1,
						state: "open",
						last_failure: "2026-12-15T12:00:00Z",
						cooldown_until: "2026-12-15T12:01:00Z",
						rate_limit_reset: null,
					},
				],
			})
			.mockResolvedValueOnce({
				circuit_states: [
					{
						provider: "primary-connection",
						failures: 0,
						state: "closed",
						last_failure: null,
						cooldown_until: null,
						rate_limit_reset: null,
					},
				],
			});
		resetProviderResilience.mockResolvedValue({ reset: true });
	});

	it("shows circuit metrics and refreshes after a confirmed reset", async () => {
		const wrapper = mount(ResilienceView, { global: { plugins: [i18n] } });
		await flushPromises();

		const row = wrapper.get("tbody tr");
		expect(row.text()).toContain("primary-connection");
		expect(row.text()).toContain("open");
		expect(row.text()).toContain("1");

		await row.get("button").trigger("click");
		await flushPromises();

		expect(resetProviderResilience).toHaveBeenCalledWith("primary-connection");
		expect(getResilience).toHaveBeenCalledTimes(2);
		expect(wrapper.get("tbody tr").text()).toContain("closed");
		expect(wrapper.get("tbody tr").text()).toContain("0");
	});

	it("renders ErrorBanner on load failure and retries fetch on click", async () => {
		getResilience.mockReset();
		getResilience
			.mockRejectedValueOnce(new Error("Resilience service unavailable"))
			.mockResolvedValueOnce({ circuit_states: [] });

		const wrapper = mount(ResilienceView, { global: { plugins: [i18n] } });
		await flushPromises();

		expect(wrapper.text()).toContain("Resilience service unavailable");
		await wrapper.get('[data-testid="error-banner-retry"]').trigger("click");
		await flushPromises();

		expect(getResilience).toHaveBeenCalledTimes(2);
		expect(wrapper.find('[data-testid="error-banner-retry"]').exists()).toBe(
			false,
		);
	});

	it("renders non-empty column headers with scope=col including the actions column", async () => {
		const wrapper = mount(ResilienceView, { global: { plugins: [i18n] } });
		await flushPromises();

		const headers = wrapper.findAll("thead th");
		expect(headers.length).toBeGreaterThan(0);
		for (const th of headers) {
			expect(th.attributes("scope")).toBe("col");
			expect(th.text().trim().length).toBeGreaterThan(0);
		}
		expect(headers[headers.length - 1].text().trim()).toBe(en.common.actions);
	});
});

import { flushPromises, mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
import HomeView from "./HomeView.vue";

const getHealth = vi.fn();
const getUsageSummary = vi.fn();
const getUsageCost = vi.fn();
const getApiKeyCount = vi.fn();
vi.mock("@/lib/api", () => ({
	useApi: () => ({ getHealth, getUsageSummary, getUsageCost, getApiKeyCount }),
}));
const fetchMetrics = vi.fn();
const homeMetrics = vi.hoisted(() => ({
	unavailable: false,
	loading: false,
	error: null as string | null,
	zeroCost: false,
	partialCost: false,
	noEntriesCost: false,
	noKnownCost: false,
}));
vi.mock("@/composables/useHomeMetrics", async () => {
	const { ref } = await import("vue");
	return {
		useHomeMetrics: () => ({
			apiKeyCount: ref(homeMetrics.unavailable ? null : 2),
			usage: ref(
				homeMetrics.unavailable
					? null
					: {
							total_requests: 14,
							total_prompt_tokens: 100,
							total_completion_tokens: 50,
						},
			),
			cost: ref(
				homeMetrics.unavailable
					? null
					: {
							total_cost_usd: homeMetrics.zeroCost ? 0 : 1.25,
							known_cost_entries:
								homeMetrics.noEntriesCost || homeMetrics.noKnownCost ? 0 : 2,
							unknown_cost_entries: homeMetrics.noEntriesCost
								? 0
								: homeMetrics.noKnownCost
									? 2
									: homeMetrics.partialCost
										? 1
										: 0,
						},
			),
			loading: ref(homeMetrics.loading),
			error: ref(homeMetrics.error),
			fetch: fetchMetrics,
		}),
	};
});
const fetchHealth = vi.fn();
const healthState = vi.hoisted(() => ({
	unavailable: false,
	loading: false,
	status: "healthy" as "healthy" | "degraded" | "no_providers_configured",
	error: null as string | null,
}));
vi.mock("@/composables/useHealth", () => ({
	useHealth: () => ({
		data: healthState.unavailable
			? null
			: {
					status: healthState.status,
					providers: [
						{ id: "openai", healthy: true, latency_ms: 82, last_error: null },
					],
				},
		loading: healthState.loading,
		error: healthState.error,
		fetch: fetchHealth,
		averageLatency: healthState.unavailable ? null : 82,
		healthyProviders: healthState.unavailable ? [] : [{ id: "openai" }],
	}),
}));
vi.mock("vue-router", () => ({ RouterLink: { template: "<a><slot /></a>" } }));
const i18n = createI18n({
	legacy: false,
	locale: "en",
	messages: { en, es },
});
describe("HomeView", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		homeMetrics.unavailable = false;
		homeMetrics.loading = false;
		homeMetrics.error = null;
		healthState.unavailable = false;
		healthState.loading = false;
		healthState.status = "healthy";
		healthState.error = null;
		i18n.global.locale.value = "en";
	});
	it("renders backend health and usage summaries as real metrics", async () => {
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("2");
		expect(wrapper.text()).toContain("14");
		expect(wrapper.text()).toContain("$1.25");
		expect(wrapper.text()).toContain("82");
	});
	it("keeps a zero total visible when all entries have a known cost", async () => {
		homeMetrics.zeroCost = true;
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("$0.00");
		homeMetrics.zeroCost = false;
	});
	it("shows unavailable values when usage and health data are missing", async () => {
		homeMetrics.unavailable = true;
		healthState.unavailable = true;
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("Requests · 24 hours");
		expect(wrapper.text()).toContain("Unavailable");
		expect(wrapper.text()).not.toContain("/ 0");
	});
	it("shows unknown cost when all entries have unknown pricing", async () => {
		homeMetrics.noKnownCost = true;
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain(en.home.costUnknown);
		homeMetrics.noKnownCost = false;
	});
	it("renders a zero cost when there are no entries", async () => {
		homeMetrics.noEntriesCost = true;
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("$0.00");
		homeMetrics.noEntriesCost = false;
	});
	it("labels a partially priced cost total", async () => {
		homeMetrics.partialCost = true;
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("partial");
		homeMetrics.partialCost = false;
	});
	it("renders explicit unavailable text instead of ambiguous dashes", async () => {
		homeMetrics.unavailable = true;
		healthState.unavailable = true;
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.text()).toContain("Unavailable");
		expect(wrapper.text()).not.toContain("/ 0");
	});
	it("shows skeleton placeholders while metrics load instead of flashing Unavailable or Unknown", () => {
		homeMetrics.unavailable = true;
		homeMetrics.loading = true;
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		expect(
			wrapper.findAll('[data-testid="home-metric-skeleton"]'),
		).toHaveLength(4);
		expect(wrapper.text()).not.toContain(en.home.metricUnavailable);
		expect(wrapper.text()).not.toContain(en.home.costUnknown);
	});
	it("renders localized system status labels in English and Spanish without raw enum strings", async () => {
		for (const status of [
			"healthy",
			"degraded",
			"no_providers_configured",
		] as const) {
			healthState.status = status;
			i18n.global.locale.value = "en";
			const enWrapper = mount(HomeView, { global: { plugins: [i18n] } });
			expect(enWrapper.text()).toContain(en.home.status[status]);
			expect(enWrapper.text()).not.toContain("no_providers_configured");

			i18n.global.locale.value = "es";
			const esWrapper = mount(HomeView, { global: { plugins: [i18n] } });
			expect(esWrapper.text()).toContain(es.home.status[status]);
		}
	});
	it("renders ErrorBanner on health error and retries both health and metrics fetches", async () => {
		healthState.error = "Gateway unreachable";
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		fetchHealth.mockClear();
		fetchMetrics.mockClear();

		expect(wrapper.text()).toContain("Gateway unreachable");
		await wrapper.get('[data-testid="error-banner-retry"]').trigger("click");
		await flushPromises();

		expect(fetchHealth).toHaveBeenCalledOnce();
		expect(fetchMetrics).toHaveBeenCalledOnce();
	});
	it("shows skeleton placeholders on health cards while useHealth is loading", () => {
		healthState.unavailable = true;
		healthState.loading = true;
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		expect(
			wrapper.findAll('[data-testid="home-health-skeleton"]'),
		).toHaveLength(3);
		const statsGrid = wrapper.get('[data-testid="home-stats-grid"]');
		expect(statsGrid.attributes("aria-busy")).toBe("true");
		expect(statsGrid.text()).not.toContain("...");
		const loadingStatus = wrapper.get('[data-testid="home-loading-status"]');
		expect(loadingStatus.attributes("role")).toBe("status");
		expect(loadingStatus.attributes("aria-live")).toBe("polite");
		expect(loadingStatus.text()).toBe(en.common.loading);
	});
	it("sets aria-busy on usage summary while metrics load and clears loading status when ready", () => {
		homeMetrics.loading = true;
		const loadingWrapper = mount(HomeView, { global: { plugins: [i18n] } });
		expect(
			loadingWrapper
				.get('[data-testid="home-stats-grid"]')
				.attributes("aria-busy"),
		).toBe("true");
		expect(
			loadingWrapper
				.get(`section[aria-label="${en.home.usageSummary}"]`)
				.attributes("aria-busy"),
		).toBe("true");
		expect(
			loadingWrapper.get('[data-testid="home-loading-status"]').text(),
		).toBe(en.common.loading);

		homeMetrics.loading = false;
		const loadedWrapper = mount(HomeView, { global: { plugins: [i18n] } });
		expect(
			loadedWrapper
				.get('[data-testid="home-stats-grid"]')
				.attributes("aria-busy"),
		).toBe("false");
		expect(
			loadedWrapper
				.get(`section[aria-label="${en.home.usageSummary}"]`)
				.attributes("aria-busy"),
		).toBe("false");
		expect(
			loadedWrapper.get('[data-testid="home-loading-status"]').text(),
		).toBe("");
	});
	it("renders a retryable ErrorBanner when useHomeMetrics fails while health succeeds", async () => {
		homeMetrics.error = "Metrics service unavailable";
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		fetchMetrics.mockClear();

		expect(wrapper.text()).toContain("Metrics service unavailable");
		expect(wrapper.text()).toContain(en.home.status.healthy);
		await wrapper.get('[data-testid="error-banner-retry"]').trigger("click");
		await flushPromises();

		expect(fetchMetrics).toHaveBeenCalledOnce();
		expect(fetchHealth).not.toHaveBeenCalled();
	});
	it("maintains contiguous heading levels without skipping from h1 to h3", async () => {
		const wrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(wrapper.findAll("h1")).toHaveLength(1);
		expect(wrapper.findAll("h2").length).toBeGreaterThanOrEqual(3);
		expect(wrapper.findAll("h3")).toHaveLength(0);

		healthState.status = "no_providers_configured";
		const emptyWrapper = mount(HomeView, { global: { plugins: [i18n] } });
		await flushPromises();
		expect(emptyWrapper.findAll("h1")).toHaveLength(1);
		expect(emptyWrapper.findAll("h3")).toHaveLength(0);
		expect(emptyWrapper.findAll("h2").map((h) => h.text())).toContain(
			en.home.noProvidersTitle,
		);
	});
});

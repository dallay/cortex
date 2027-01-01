import { flushPromises, mount } from "@vue/test-utils";
import { describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
import AsyncViewState from "./AsyncViewState.vue";

function makeI18n(locale: "en" | "es" = "en") {
	return createI18n({
		legacy: false,
		locale,
		messages: { en, es },
	});
}

describe("AsyncViewState", () => {
	it("renders spinner loading state by default when loading is true", () => {
		const wrapper = mount(AsyncViewState, {
			props: { loading: true },
			slots: { default: '<div data-testid="content">Loaded</div>' },
			global: { plugins: [makeI18n("en")] },
		});

		expect(wrapper.text()).toContain(en.common.loading);
		expect(wrapper.find('[data-testid="content"]').exists()).toBe(false);
		expect(wrapper.find('[data-testid="async-view-skeleton"]').exists()).toBe(
			false,
		);
	});

	it("renders skeleton placeholders when loadingMode is skeleton", () => {
		const wrapper = mount(AsyncViewState, {
			props: { loading: true, loadingMode: "skeleton" },
			slots: { default: '<div data-testid="content">Loaded</div>' },
			global: { plugins: [makeI18n("en")] },
		});

		const skeleton = wrapper.get('[data-testid="async-view-skeleton"]');
		expect(skeleton.attributes("role")).toBe("status");
		expect(skeleton.attributes("aria-live")).toBe("polite");
		expect(skeleton.attributes("aria-atomic")).toBe("true");
		expect(skeleton.attributes("aria-busy")).toBe("true");
		expect(skeleton.get(".sr-only").text()).toBe(en.common.loading);
		expect(wrapper.findAll('[data-slot="skeleton"]').length).toBeGreaterThan(0);
		expect(wrapper.find('[data-testid="content"]').exists()).toBe(false);
	});

	it("uses custom loadingMessage for the skeleton visually hidden status text", () => {
		const wrapper = mount(AsyncViewState, {
			props: {
				loading: true,
				loadingMode: "skeleton",
				loadingMessage: "Loading usage records...",
			},
			slots: { default: '<div data-testid="content">Loaded</div>' },
			global: { plugins: [makeI18n("en")] },
		});

		expect(
			wrapper.get('[data-testid="async-view-skeleton"] .sr-only').text(),
		).toBe("Loading usage records...");
	});

	it("renders custom loading slot when provided", () => {
		const wrapper = mount(AsyncViewState, {
			props: { loading: true },
			slots: {
				loading: '<div data-testid="custom-loading">Custom loading</div>',
				default: '<div data-testid="content">Loaded</div>',
			},
			global: { plugins: [makeI18n("en")] },
		});

		expect(wrapper.find('[data-testid="custom-loading"]').exists()).toBe(true);
		expect(wrapper.find('[data-testid="content"]').exists()).toBe(false);
	});

	it("renders ErrorBanner with working retry and disables Retry while pending", async () => {
		let resolveRetry: (() => void) | undefined;
		const onRetry = vi.fn(
			() =>
				new Promise<void>((resolve) => {
					resolveRetry = resolve;
				}),
		);

		const wrapper = mount(AsyncViewState, {
			props: { loading: false, error: "Gateway timeout", onRetry },
			slots: { default: '<div data-testid="content">Loaded</div>' },
			global: { plugins: [makeI18n("en")] },
		});

		expect(wrapper.text()).toContain("Gateway timeout");
		expect(wrapper.find('[data-testid="content"]').exists()).toBe(false);

		const retryBtn = wrapper.get('[data-testid="error-banner-retry"]');
		expect(retryBtn.attributes("disabled")).toBeUndefined();

		await retryBtn.trigger("click");
		expect(onRetry).toHaveBeenCalledOnce();
		expect(retryBtn.attributes("disabled")).toBeDefined();

		await retryBtn.trigger("click");
		expect(onRetry).toHaveBeenCalledOnce();

		resolveRetry?.();
		await flushPromises();
		expect(retryBtn.attributes("disabled")).toBeUndefined();
	});

	it("renders EmptyState when empty is true and emptyTitle is provided", () => {
		const wrapper = mount(AsyncViewState, {
			props: {
				loading: false,
				empty: true,
				emptyTitle: "Nothing here",
				emptyDescription: "Create an item to get started",
			},
			slots: { default: '<div data-testid="content">Loaded</div>' },
			global: { plugins: [makeI18n("en")] },
		});

		expect(wrapper.text()).toContain("Nothing here");
		expect(wrapper.text()).toContain("Create an item to get started");
		expect(wrapper.find('[data-testid="content"]').exists()).toBe(false);
	});

	it("renders custom empty slot when provided", () => {
		const wrapper = mount(AsyncViewState, {
			props: { loading: false, empty: true },
			slots: {
				empty: '<div data-testid="custom-empty">Custom empty</div>',
				default: '<div data-testid="content">Loaded</div>',
			},
			global: { plugins: [makeI18n("en")] },
		});

		expect(wrapper.find('[data-testid="custom-empty"]').exists()).toBe(true);
		expect(wrapper.find('[data-testid="content"]').exists()).toBe(false);
	});

	it("renders default slot content when loaded without error or empty state", () => {
		const wrapper = mount(AsyncViewState, {
			props: { loading: false, error: null, empty: false },
			slots: { default: '<div data-testid="content">Loaded</div>' },
			global: { plugins: [makeI18n("en")] },
		});

		expect(wrapper.find('[data-testid="content"]').exists()).toBe(true);
		expect(wrapper.find('[role="alert"]').exists()).toBe(false);
	});
});

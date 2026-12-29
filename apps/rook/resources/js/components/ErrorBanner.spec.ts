import { flushPromises, mount } from "@vue/test-utils";
import { describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
import ErrorBanner from "./ErrorBanner.vue";

function makeI18n(locale: "en" | "es" = "en") {
	return createI18n({
		legacy: false,
		locale,
		messages: { en, es },
	});
}

describe("ErrorBanner", () => {
	it("renders only the alert message with no buttons when neither onRetry nor onDismiss is provided", () => {
		const wrapper = mount(ErrorBanner, {
			props: { message: "Something failed" },
			global: { plugins: [makeI18n("en")] },
		});

		expect(wrapper.text()).toContain("Something failed");
		expect(wrapper.findAll("button")).toHaveLength(0);
	});

	it("renders a localized Retry button only when onRetry is provided and calls it on click", async () => {
		const onRetry = vi.fn();
		const i18n = makeI18n("en");
		const wrapper = mount(ErrorBanner, {
			props: { message: "Load failed", onRetry },
			global: { plugins: [i18n] },
		});

		const retryBtn = wrapper.get('[data-testid="error-banner-retry"]');
		expect(retryBtn.text()).toBe(en.common.retry);
		expect(wrapper.find('[data-testid="error-banner-dismiss"]').exists()).toBe(
			false,
		);

		await retryBtn.trigger("click");
		expect(onRetry).toHaveBeenCalledOnce();

		i18n.global.locale.value = "es";
		await wrapper.vm.$nextTick();
		expect(wrapper.get('[data-testid="error-banner-retry"]').text()).toBe(
			es.common.retry,
		);
	});

	it("renders a localized Dismiss button only when onDismiss is provided and calls it on click", async () => {
		const onDismiss = vi.fn();
		const i18n = makeI18n("en");
		const wrapper = mount(ErrorBanner, {
			props: { message: "Mutation failed", onDismiss },
			global: { plugins: [i18n] },
		});

		const dismissBtn = wrapper.get('[data-testid="error-banner-dismiss"]');
		expect(dismissBtn.text()).toBe(en.common.dismiss);
		expect(wrapper.find('[data-testid="error-banner-retry"]').exists()).toBe(
			false,
		);

		await dismissBtn.trigger("click");
		expect(onDismiss).toHaveBeenCalledOnce();

		i18n.global.locale.value = "es";
		await wrapper.vm.$nextTick();
		expect(wrapper.get('[data-testid="error-banner-dismiss"]').text()).toBe(
			es.common.dismiss,
		);
	});

	it("preserves custom default slot content and omits built-in action buttons", () => {
		const wrapper = mount(ErrorBanner, {
			props: {
				message: "Custom error",
				onRetry: vi.fn(),
				onDismiss: vi.fn(),
			},
			slots: {
				default: '<button data-testid="custom-action">Custom</button>',
			},
			global: { plugins: [makeI18n("en")] },
		});

		expect(wrapper.find('[data-testid="custom-action"]').exists()).toBe(true);
		expect(wrapper.find('[data-testid="error-banner-retry"]').exists()).toBe(
			false,
		);
		expect(wrapper.find('[data-testid="error-banner-dismiss"]').exists()).toBe(
			false,
		);
	});

	it("disables Retry while an async onRetry promise is pending and prevents duplicate calls", async () => {
		let resolveRetry: (() => void) | undefined;
		const onRetry = vi.fn(
			() =>
				new Promise<void>((resolve) => {
					resolveRetry = resolve;
				}),
		);
		const wrapper = mount(ErrorBanner, {
			props: { message: "Timeout", onRetry },
			global: { plugins: [makeI18n("en")] },
		});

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

	it("disables Retry when retrying prop is true", async () => {
		const onRetry = vi.fn();
		const wrapper = mount(ErrorBanner, {
			props: { message: "Retrying", onRetry, retrying: true },
			global: { plugins: [makeI18n("en")] },
		});

		const retryBtn = wrapper.get('[data-testid="error-banner-retry"]');
		expect(retryBtn.attributes("disabled")).toBeDefined();

		await retryBtn.trigger("click");
		expect(onRetry).not.toHaveBeenCalled();
	});
});

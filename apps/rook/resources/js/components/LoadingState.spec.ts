import { mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
import LoadingState from "./LoadingState.vue";

function makeI18n(locale: "en" | "es" = "en") {
	return createI18n({
		legacy: false,
		locale,
		messages: { en, es },
	});
}

describe("LoadingState", () => {
	it("exposes polite live-region attributes and hides the decorative spinner icon", () => {
		const wrapper = mount(LoadingState, {
			props: { message: "Loading providers..." },
			global: { plugins: [makeI18n("en")] },
		});

		const status = wrapper.get('[role="status"]');
		expect(status.attributes("aria-live")).toBe("polite");
		expect(status.attributes("aria-atomic")).toBe("true");
		expect(wrapper.find("svg").attributes("aria-hidden")).toBe("true");
		expect(status.text()).toContain("Loading providers...");
		expect(wrapper.find(".sr-only").exists()).toBe(false);
	});

	it("renders a visually hidden localized fallback label when message is empty", () => {
		const wrapper = mount(LoadingState, {
			global: { plugins: [makeI18n("es")] },
		});

		const status = wrapper.get('[role="status"]');
		expect(status.attributes("aria-live")).toBe("polite");
		expect(status.attributes("aria-atomic")).toBe("true");
		expect(wrapper.get(".sr-only").text()).toBe(es.common.loading);
	});
});

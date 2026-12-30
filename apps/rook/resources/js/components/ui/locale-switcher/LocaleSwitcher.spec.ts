import { mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
import LocaleSwitcher from "./LocaleSwitcher.vue";

function mountLocaleSwitcher(locale: "en" | "es") {
	const i18n = createI18n({
		legacy: false,
		locale,
		messages: { en, es },
	});
	return mount(LocaleSwitcher, {
		global: { plugins: [i18n] },
	});
}

describe("LocaleSwitcher", () => {
	it("exposes a localized aria-label on SelectTrigger in English", () => {
		const wrapper = mountLocaleSwitcher("en");
		const trigger = wrapper.find('[data-slot="select-trigger"]');
		expect(trigger.exists()).toBe(true);
		expect(trigger.attributes("aria-label")).toBe("Select language");
	});

	it("exposes a localized aria-label on SelectTrigger in Spanish", () => {
		const wrapper = mountLocaleSwitcher("es");
		const trigger = wrapper.find('[data-slot="select-trigger"]');
		expect(trigger.exists()).toBe(true);
		expect(trigger.attributes("aria-label")).toBe("Seleccionar idioma");
	});
});

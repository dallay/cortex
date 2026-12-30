import { mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
import { useThemeStore } from "@/stores/theme";
import ThemeToggle from "./ThemeToggle.vue";

function mountThemeToggle(locale: "en" | "es" = "en") {
	const pinia = createPinia();
	setActivePinia(pinia);
	const i18n = createI18n({
		legacy: false,
		locale,
		messages: { en, es },
	});
	const wrapper = mount(ThemeToggle, {
		global: { plugins: [pinia, i18n] },
	});
	return { wrapper, store: useThemeStore() };
}

describe("ThemeToggle", () => {
	beforeEach(() => {
		localStorage.clear();
		document.documentElement.classList.remove("dark");
	});

	it('renders a button with type="button", localized aria-label/title, and hidden SVG', async () => {
		const { wrapper, store } = mountThemeToggle("en");
		store.setTheme("dark");
		await wrapper.vm.$nextTick();

		const button = wrapper.find("button");
		expect(button.exists()).toBe(true);
		expect(button.attributes("type")).toBe("button");
		expect(button.attributes("aria-label")).toBe("Switch to light mode");
		expect(button.attributes("title")).toBe("Switch to light mode");

		const svg = button.find("svg");
		expect(svg.exists()).toBe(true);
		expect(svg.attributes("aria-hidden")).toBe("true");
		expect(svg.attributes("role")).toBeUndefined();
		expect(svg.attributes("aria-label")).toBeUndefined();

		store.setTheme("light");
		await wrapper.vm.$nextTick();

		expect(button.attributes("aria-label")).toBe("Switch to dark mode");
		expect(button.attributes("title")).toBe("Switch to dark mode");
		expect(button.find("svg").attributes("aria-hidden")).toBe("true");
	});

	it("uses Spanish translations when locale is es", async () => {
		const { wrapper, store } = mountThemeToggle("es");
		store.setTheme("dark");
		await wrapper.vm.$nextTick();

		const button = wrapper.find("button");
		expect(button.attributes("aria-label")).toBe("Cambiar a modo claro");
		expect(button.attributes("title")).toBe("Cambiar a modo claro");

		store.setTheme("light");
		await wrapper.vm.$nextTick();

		expect(button.attributes("aria-label")).toBe("Cambiar a modo oscuro");
		expect(button.attributes("title")).toBe("Cambiar a modo oscuro");
	});
});

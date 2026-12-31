import { mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import { createI18n } from "vue-i18n";
import SkipLink from "@/components/SkipLink.vue";
import en from "@/locales/en.json";
import es from "@/locales/es.json";

function buildI18n(locale: "en" | "es" = "en") {
	return createI18n({
		legacy: false,
		locale,
		messages: { en, es },
	});
}

describe("SkipLink", () => {
	it.each([
		["en", "Skip to main content"],
		["es", "Saltar al contenido principal"],
	] as const)(
		"renders localized skip link targeting #main-content in %s",
		(locale, expectedLabel) => {
			const wrapper = mount(SkipLink, {
				global: { plugins: [buildI18n(locale)] },
			});

			const link = wrapper.get("a");
			expect(link.attributes("href")).toBe("#main-content");
			expect(link.text()).toBe(expectedLabel);
			expect(link.classes()).toContain("sr-only");
			expect(link.classes()).toContain("focus:not-sr-only");
		},
	);

	it("moves keyboard focus to the target landmark when activated", async () => {
		const main = document.createElement("main");
		main.id = "main-content";
		main.tabIndex = -1;
		document.body.appendChild(main);

		const wrapper = mount(SkipLink, {
			attachTo: document.body,
			global: { plugins: [buildI18n("en")] },
		});

		try {
			await wrapper.get("a").trigger("click");
			expect(document.activeElement).toBe(main);
		} finally {
			wrapper.unmount();
			main.remove();
		}
	});
});

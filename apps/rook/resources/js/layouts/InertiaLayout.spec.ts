import { mount } from "@vue/test-utils";
import { describe, expect, it, vi } from "vitest";
import { defineComponent, h } from "vue";
import { createI18n } from "vue-i18n";
import SidebarInset from "@/components/ui/sidebar/SidebarInset.vue";
import InertiaLayout from "@/layouts/InertiaLayout.vue";
import en from "@/locales/en.json";
import es from "@/locales/es.json";

const mockPage = vi.hoisted(() => ({
	component: "Home",
	props: {
		auth: { username: "admin" as string | null },
	},
}));

vi.mock("@inertiajs/vue3", () => ({
	usePage: () => mockPage,
}));

vi.mock("@/components/AppSidebar.vue", () => ({
	default: defineComponent({
		props: {
			inertiaPage: Boolean,
			username: { type: String, default: null },
		},
		setup(props) {
			return () =>
				h("aside", {
					"data-testid": "app-sidebar",
					"data-inertia-page": String(props.inertiaPage),
					"data-username": props.username ?? "",
				});
		},
	}),
}));

vi.mock("@/components/ui/locale-switcher", () => ({
	LocaleSwitcher: defineComponent({
		setup: () => () => h("div", { "data-testid": "locale-switcher" }),
	}),
}));

vi.mock("@/components/ui/theme-toggle/ThemeToggle.vue", () => ({
	default: defineComponent({
		setup: () => () => h("div", { "data-testid": "theme-toggle" }),
	}),
}));

vi.mock("@/components/ui/separator", () => ({
	Separator: defineComponent({
		setup: () => () => h("span"),
	}),
}));

vi.mock("@/components/ui/sidebar", () => ({
	SidebarInset,
	SidebarProvider: { template: "<div><slot /></div>" },
	SidebarTrigger: { template: '<button type="button" />' },
}));

function buildI18n(locale: "en" | "es" = "en") {
	return createI18n({
		legacy: false,
		locale,
		messages: { en, es },
	});
}

describe("InertiaLayout", () => {
	it("renders a single main landmark, a top-level header outside main, a skip link, and no duplicate h1 in the top bar", () => {
		const wrapper = mount(InertiaLayout, {
			slots: {
				default: "<h1>Dashboard</h1><p>Content</p>",
			},
			global: { plugins: [buildI18n("en")] },
		});

		expect(wrapper.findAll("main")).toHaveLength(1);
		const main = wrapper.get("main#main-content");
		expect(main.attributes("tabindex")).toBe("-1");

		const header = wrapper.get("header");
		expect(header.element.closest("main")).toBeNull();
		expect(header.findAll("h1")).toHaveLength(0);
		expect(header.text()).toContain("Dashboard");

		expect(wrapper.findAll("h1")).toHaveLength(1);
		expect(wrapper.get('a[href="#main-content"]').text()).toBe(
			"Skip to main content",
		);
	});
});

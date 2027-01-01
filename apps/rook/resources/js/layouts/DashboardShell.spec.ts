import { mount } from "@vue/test-utils";
import { describe, expect, it, vi } from "vitest";
import { defineComponent, h } from "vue";
import { createI18n } from "vue-i18n";
import SidebarInset from "@/components/ui/sidebar/SidebarInset.vue";
import DashboardShell from "@/layouts/DashboardShell.vue";
import en from "@/locales/en.json";
import es from "@/locales/es.json";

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
		setup: () => () => h("span", { "data-testid": "separator" }),
	}),
}));

vi.mock("@/components/ui/sidebar", async () => {
	const passthrough = {
		template: '<div data-testid="sidebar-provider"><slot /></div>',
	};
	return {
		SidebarInset,
		SidebarProvider: passthrough,
		SidebarTrigger: {
			template: '<button type="button" data-testid="sidebar-trigger" />',
		},
	};
});

function buildI18n(locale: "en" | "es" = "en") {
	return createI18n({
		legacy: false,
		locale,
		messages: { en, es },
	});
}

describe("DashboardShell", () => {
	it("renders a skip link before the sidebar, a top-level header, and a single non-nested main landmark", () => {
		const wrapper = mount(DashboardShell, {
			props: { inertiaPage: true, username: "alice" },
			slots: {
				"header-context": '<span data-testid="ctx">Context</span>',
				default: '<div data-testid="page-body">Body</div>',
			},
			global: { plugins: [buildI18n("en")] },
		});

		const inset = wrapper.get('[data-slot="sidebar-inset"]');
		expect(inset.element.tagName).toBe("DIV");

		const mains = wrapper.findAll("main");
		expect(mains).toHaveLength(1);
		expect(mains[0].attributes("id")).toBe("main-content");
		expect(mains[0].attributes("tabindex")).toBe("-1");
		expect(mains[0].findAll("main")).toHaveLength(0);

		const header = wrapper.get("header");
		expect(header.element.closest("main")).toBeNull();
		expect(header.get('[data-testid="ctx"]').text()).toBe("Context");

		const skipLink = wrapper.get('a[href="#main-content"]');
		const sidebar = wrapper.get('[data-testid="app-sidebar"]');
		expect(
			skipLink.element.compareDocumentPosition(sidebar.element) &
				Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();

		expect(sidebar.attributes("data-inertia-page")).toBe("true");
		expect(sidebar.attributes("data-username")).toBe("alice");
		expect(mains[0].get('[data-testid="page-body"]').text()).toBe("Body");
	});

	it("moves focus into #main-content when the skip link is clicked", async () => {
		const wrapper = mount(DashboardShell, {
			attachTo: document.body,
			global: { plugins: [buildI18n("en")] },
		});

		try {
			const skipLink = wrapper.get('a[href="#main-content"]');
			const main = wrapper.get("main#main-content");
			await skipLink.trigger("click");
			expect(document.activeElement).toBe(main.element);
		} finally {
			wrapper.unmount();
		}
	});
});

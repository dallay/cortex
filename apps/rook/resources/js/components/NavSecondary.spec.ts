import { mount } from "@vue/test-utils";
import { describe, expect, it, vi } from "vitest";
import { defineComponent, h } from "vue";
import { createI18n } from "vue-i18n";
import NavSecondary from "@/components/NavSecondary.vue";
import en from "@/locales/en.json";
import es from "@/locales/es.json";

vi.mock("@/components/ui/sidebar", () => {
	const passthrough = { template: "<div><slot /></div>" };
	return {
		SidebarGroup: passthrough,
		SidebarGroupLabel: {
			template: '<div data-testid="sidebar-group-label"><slot /></div>',
		},
		SidebarMenu: passthrough,
		SidebarMenuButton: passthrough,
		SidebarMenuItem: passthrough,
	};
});

const InertiaLinkStub = defineComponent({
	name: "Link",
	props: { href: String },
	setup(props, { slots }) {
		return () =>
			h(
				"a",
				{ href: props.href, "data-testid": "inertia-link" },
				slots.default?.(),
			);
	},
});

const RouterLinkStub = defineComponent({
	name: "RouterLink",
	props: { to: String },
	setup(props, { slots }) {
		return () =>
			h(
				"a",
				{ href: props.to, "data-testid": "router-link" },
				slots.default?.(),
			);
	},
});

const icon = defineComponent({
	setup: () => () => h("svg"),
});

function mountNavSecondary(
	items: { title: string; url: string; icon: typeof icon }[],
	options: { inertiaPage?: boolean; locale?: "en" | "es" } = {},
) {
	return mount(NavSecondary, {
		props: { inertiaPage: options.inertiaPage ?? false, items },
		global: {
			plugins: [
				createI18n({
					legacy: false,
					locale: options.locale ?? "en",
					messages: { en, es },
				}),
			],
			stubs: {
				InertiaLink: InertiaLinkStub,
				Link: InertiaLinkStub,
				RouterLink: RouterLinkStub,
			},
		},
	});
}

describe("NavSecondary", () => {
	it.each([false, true])(
		"renders external https links as native anchors with target=_blank and rel=noopener noreferrer (inertiaPage=%s)",
		(inertiaPage) => {
			const wrapper = mountNavSecondary(
				[
					{
						title: "Issues",
						url: "https://github.com/dallay/cortex/issues",
						icon,
					},
					{
						title: "DeepWiki",
						url: "https://deepwiki.com/dallay/cortex",
						icon,
					},
				],
				{ inertiaPage },
			);

			const issuesLink = wrapper.find(
				'a[href="https://github.com/dallay/cortex/issues"]',
			);
			const deepwikiLink = wrapper.find(
				'a[href="https://deepwiki.com/dallay/cortex"]',
			);

			expect(issuesLink.exists()).toBe(true);
			expect(issuesLink.attributes("target")).toBe("_blank");
			expect(issuesLink.attributes("rel")).toBe("noopener noreferrer");

			expect(deepwikiLink.exists()).toBe(true);
			expect(deepwikiLink.attributes("target")).toBe("_blank");
			expect(deepwikiLink.attributes("rel")).toBe("noopener noreferrer");

			expect(wrapper.find('[data-testid="router-link"]').exists()).toBe(false);
			expect(wrapper.find('[data-testid="inertia-link"]').exists()).toBe(false);
		},
	);

	it("renders internal links with RouterLink in SPA mode and InertiaLink in Inertia mode", () => {
		const spaWrapper = mountNavSecondary(
			[{ title: "Settings", url: "/settings", icon }],
			{ inertiaPage: false },
		);
		expect(
			spaWrapper.find('[data-testid="router-link"][href="/settings"]').exists(),
		).toBe(true);

		const inertiaWrapper = mountNavSecondary(
			[{ title: "Settings", url: "/settings", icon }],
			{ inertiaPage: true },
		);
		expect(
			inertiaWrapper
				.find('[data-testid="inertia-link"][href="/dashboard/settings"]')
				.exists(),
		).toBe(true);
	});

	it("localizes the group heading in English and Spanish", () => {
		const enWrapper = mountNavSecondary([], { locale: "en" });
		expect(enWrapper.get('[data-testid="sidebar-group-label"]').text()).toBe(
			"Support",
		);

		const esWrapper = mountNavSecondary([], { locale: "es" });
		expect(esWrapper.get('[data-testid="sidebar-group-label"]').text()).toBe(
			"Soporte",
		);
	});
});

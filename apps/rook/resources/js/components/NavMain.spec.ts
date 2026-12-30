import { mount } from "@vue/test-utils";
import { describe, expect, it, vi } from "vitest";
import { defineComponent, h } from "vue";
import { createI18n } from "vue-i18n";
import NavMain from "@/components/NavMain.vue";
import { navigationConfig } from "@/config/navigation";

vi.mock("@/components/ui/collapsible", () => {
	const passthrough = { template: "<div><slot /></div>" };
	return {
		Collapsible: passthrough,
		CollapsibleContent: passthrough,
		CollapsibleTrigger: passthrough,
	};
});

vi.mock("@/components/ui/sidebar", () => {
	const passthrough = { template: "<div><slot /></div>" };
	return {
		SidebarGroup: passthrough,
		SidebarGroupLabel: passthrough,
		SidebarMenu: passthrough,
		SidebarMenuAction: passthrough,
		SidebarMenuButton: passthrough,
		SidebarMenuItem: passthrough,
		SidebarMenuSub: passthrough,
		SidebarMenuSubButton: passthrough,
		SidebarMenuSubItem: passthrough,
	};
});

const passthrough = defineComponent({
	setup(_props, { attrs, slots }) {
		return () => h("div", attrs, slots.default?.());
	},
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

const icon = defineComponent({
	setup: () => () => h("svg"),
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

function mountNavMain(
	items: {
		title: string;
		url: string;
		icon: typeof icon;
		isActive?: boolean;
		fullPage?: boolean;
		items?: { title: string; url: string }[];
	}[],
	inertiaPage = false,
) {
	return mount(NavMain, {
		props: { inertiaPage, items },
		global: {
			plugins: [
				createI18n({
					legacy: false,
					locale: "en",
					messages: { en: { sidebar: { platform: "Platform" } } },
				}),
			],
			stubs: {
				Collapsible: passthrough,
				CollapsibleContent: passthrough,
				CollapsibleTrigger: passthrough,
				SidebarGroup: passthrough,
				SidebarGroupLabel: passthrough,
				SidebarMenu: passthrough,
				SidebarMenuAction: passthrough,
				SidebarMenuButton: passthrough,
				SidebarMenuItem: passthrough,
				SidebarMenuSub: passthrough,
				SidebarMenuSubButton: passthrough,
				SidebarMenuSubItem: passthrough,
				InertiaLink: InertiaLinkStub,
				Link: InertiaLinkStub,
				RouterLink: RouterLinkStub,
			},
		},
	});
}

describe("NavMain", () => {
	it("uses a full-page anchor for catalog navigation from an Inertia page", () => {
		const wrapper = mount(NavMain, {
			props: {
				inertiaPage: true,
				items: [
					{
						title: "Free Models",
						url: "/free-models",
						icon,
						fullPage: true,
					},
				],
			},
			global: {
				plugins: [
					createI18n({
						legacy: false,
						locale: "en",
						messages: { en: { sidebar: { platform: "Platform" } } },
					}),
				],
				stubs: {
					Collapsible: passthrough,
					SidebarGroup: passthrough,
					SidebarGroupLabel: passthrough,
					SidebarMenu: passthrough,
					SidebarMenuButton: passthrough,
					SidebarMenuItem: passthrough,
					Link: InertiaLinkStub,
					InertiaLink: InertiaLinkStub,
				},
			},
		});

		expect(wrapper.find('a[href="/dashboard/free-models"]').exists()).toBe(
			true,
		);
		expect(wrapper.find('[data-testid="inertia-link"]').exists()).toBe(false);
	});

	it("uses Vue Router links for SPA navigation", () => {
		const wrapper = mountNavMain([
			{ title: "Providers", url: "/providers", icon },
		]);

		expect(
			wrapper.find('[data-testid="router-link"][href="/providers"]').exists(),
		).toBe(true);
		expect(wrapper.find('[data-testid="inertia-link"]').exists()).toBe(false);
	});

	it("maps Inertia root and nested navigation to dashboard paths", () => {
		const wrapper = mountNavMain(
			[
				{
					title: "Dashboard",
					url: "/",
					icon,
					isActive: true,
					items: [{ title: "Providers", url: "/providers" }],
				},
			],
			true,
		);

		expect(
			wrapper.find('[data-testid="inertia-link"][href="/dashboard/"]').exists(),
		).toBe(true);
		expect(
			wrapper
				.find('[data-testid="inertia-link"][href="/dashboard/providers"]')
				.exists(),
		).toBe(true);
		expect(wrapper.text()).toContain("Providers");
	});

	it("renders standard anchor tags for all SPA-only routes and InertiaLink for Inertia routes on Inertia pages", () => {
		const items = navigationConfig.main.map((item) => ({
			title: item.titleKey,
			url: item.url,
			icon,
			isActive: item.isActive,
			fullPage: item.fullPage,
			items: item.items?.map((sub) => ({
				title: sub.titleKey,
				url: sub.url,
			})),
		}));

		const wrapper = mountNavMain(items, true);

		for (const item of navigationConfig.main) {
			const expectedHref =
				item.url === "/" ? "/dashboard/" : `/dashboard${item.url}`;
			if (item.fullPage) {
				expect(
					wrapper
						.find(`a[href="${expectedHref}"]:not([data-testid="inertia-link"])`)
						.exists(),
					`SPA route ${item.url} should render standard anchor`,
				).toBe(true);
			} else {
				expect(
					wrapper
						.find(`[data-testid="inertia-link"][href="${expectedHref}"]`)
						.exists(),
					`Inertia route ${item.url} should render InertiaLink`,
				).toBe(true);
			}
		}
	});

	it("keeps Vue Router links for fullPage items when already in SPA mode", () => {
		const wrapper = mountNavMain(
			[
				{ title: "Playground", url: "/playground", icon, fullPage: true },
				{ title: "Combos", url: "/combos", icon, fullPage: true },
			],
			false,
		);

		expect(
			wrapper.find('[data-testid="router-link"][href="/playground"]').exists(),
		).toBe(true);
		expect(
			wrapper.find('[data-testid="router-link"][href="/combos"]').exists(),
		).toBe(true);
		expect(wrapper.find('[data-testid="inertia-link"]').exists()).toBe(false);
	});
});

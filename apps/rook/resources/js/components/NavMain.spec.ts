import { mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import { defineComponent, h } from "vue";
import { createI18n } from "vue-i18n";
import NavMain from "@/components/NavMain.vue";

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
});

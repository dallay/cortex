import { mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import Button from "./Button.vue";

describe("Button", () => {
	it('defaults to type="button" when rendered as a native button', () => {
		const wrapper = mount(Button, { slots: { default: "Click me" } });
		const button = wrapper.find("button");
		expect(button.exists()).toBe(true);
		expect(button.attributes("type")).toBe("button");
	});

	it("preserves an explicit type attribute", () => {
		const wrapper = mount(Button, {
			props: { type: "submit" },
			slots: { default: "Save" },
		});
		expect(wrapper.find("button").attributes("type")).toBe("submit");
	});

	it("omits type when rendered as a non-button element", () => {
		const wrapper = mount(Button, {
			props: { as: "a" },
			attrs: { href: "/docs" },
			slots: { default: "Docs" },
		});
		const link = wrapper.find("a");
		expect(link.exists()).toBe(true);
		expect(link.attributes("type")).toBeUndefined();
	});

	it("omits type when asChild is true", () => {
		const wrapper = mount(Button, {
			props: { asChild: true },
			slots: { default: '<a href="/docs">Docs</a>' },
		});
		const link = wrapper.find("a");
		expect(link.exists()).toBe(true);
		expect(link.attributes("type")).toBeUndefined();
	});
});

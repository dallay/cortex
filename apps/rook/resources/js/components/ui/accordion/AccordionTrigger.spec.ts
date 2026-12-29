import { mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import { Accordion, AccordionItem, AccordionTrigger } from "./index";

describe("AccordionTrigger", () => {
	it("renders the #leading slot inside AccordionHeader outside the trigger button", () => {
		const wrapper = mount({
			components: { Accordion, AccordionItem, AccordionTrigger },
			template: `
				<Accordion type="multiple">
					<AccordionItem value="openai">
						<AccordionTrigger>
							<template #leading>
								<button type="button" role="checkbox" aria-checked="false" aria-label="Select all OpenAI providers" data-testid="leading-checkbox" />
							</template>
							<span>OpenAI</span>
						</AccordionTrigger>
					</AccordionItem>
				</Accordion>
			`,
		});

		const trigger = wrapper.find('[data-slot="accordion-trigger"]');
		const checkbox = wrapper.find('[data-testid="leading-checkbox"]');

		expect(trigger.exists()).toBe(true);
		expect(trigger.element.tagName).toBe("BUTTON");
		expect(checkbox.exists()).toBe(true);
		expect(trigger.find('[data-testid="leading-checkbox"]').exists()).toBe(
			false,
		);
		expect(trigger.findAll("button")).toHaveLength(0);
		expect(trigger.findAll('[role="checkbox"]')).toHaveLength(0);
		expect(trigger.find("svg").attributes("aria-hidden")).toBe("true");
	});
});

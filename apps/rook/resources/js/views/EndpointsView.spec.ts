import { mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import EndpointsView from "./EndpointsView.vue";

function mountView() {
	const i18n = createI18n({
		legacy: false,
		locale: "en",
		messages: { en },
	});
	return mount(EndpointsView, {
		global: { plugins: [i18n] },
	});
}

describe("EndpointsView", () => {
	beforeEach(() => {
		localStorage.clear();
		vi.restoreAllMocks();
	});

	it("lists only the 4 mounted gateway endpoints", () => {
		const wrapper = mountView();
		const rows = wrapper.findAll('[data-testid="endpoint-row"]');
		const paths = rows.map((row) => row.text());

		expect(rows).toHaveLength(4);
		expect(paths.some((t) => t.includes("/chat/completions"))).toBe(true);
		expect(paths.some((t) => t.includes("/responses"))).toBe(true);
		expect(paths.some((t) => t.includes("/messages"))).toBe(true);
		expect(paths.some((t) => t.includes("/models"))).toBe(true);

		const fullText = wrapper.text();
		for (const unmounted of [
			"/completions",
			"/embeddings",
			"/images/generations",
			"/audio/transcriptions",
			"/audio/speech",
			"/files",
			"/batches",
		]) {
			// Ensure none of the unmounted paths appear as standalone endpoint paths
			if (unmounted === "/completions") {
				expect(paths.some((t) => t.includes("POST/completions"))).toBe(false);
			} else {
				expect(fullText).not.toContain(unmounted);
			}
		}
	});

	it("edits and resets the base URL inline without calling window.prompt", async () => {
		const promptSpy = vi.spyOn(window, "prompt").mockReturnValue("https://bad");
		const wrapper = mountView();

		await wrapper.get('[data-testid="base-url-edit"]').trigger("click");
		expect(promptSpy).not.toHaveBeenCalled();

		const input = wrapper.get('[data-testid="base-url-input"]');
		await input.setValue("https://gateway.example.com/v1");
		await wrapper.get('[data-testid="base-url-form"]').trigger("submit");

		expect(wrapper.get('[data-testid="base-url-value"]').text()).toBe(
			"https://gateway.example.com/v1",
		);
		expect(
			wrapper.get('[data-testid="quickstart-code-curl"]').text(),
		).toContain("https://gateway.example.com/v1/chat/completions");

		await wrapper.get('[data-testid="base-url-reset"]').trigger("click");
		expect(wrapper.get('[data-testid="base-url-value"]').text()).not.toBe(
			"https://gateway.example.com/v1",
		);
	});

	it("renders quickstart snippet tabs for curl, Python, TypeScript, and Anthropic", () => {
		const wrapper = mountView();
		expect(wrapper.find('[data-testid="quickstart-tab-curl"]').exists()).toBe(
			true,
		);
		expect(wrapper.find('[data-testid="quickstart-tab-python"]').exists()).toBe(
			true,
		);
		expect(
			wrapper.find('[data-testid="quickstart-tab-typescript"]').exists(),
		).toBe(true);
		expect(
			wrapper.find('[data-testid="quickstart-tab-anthropic"]').exists(),
		).toBe(true);
	});
});

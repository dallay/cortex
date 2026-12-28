import { mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import { createMemoryHistory, createRouter } from "vue-router";
import en from "@/locales/en.json";
import EndpointsView from "./EndpointsView.vue";

function makeI18n() {
	return createI18n({
		legacy: false,
		locale: "en",
		messages: { en },
	});
}

async function mountEndpoints() {
	const router = createRouter({
		history: createMemoryHistory(),
		routes: [
			{ path: "/endpoints", name: "Endpoints", component: EndpointsView },
			{
				path: "/playground",
				name: "Playground",
				component: { template: "<div />" },
			},
		],
	});
	await router.push("/endpoints");
	await router.isReady();

	const wrapper = mount(EndpointsView, {
		global: {
			plugins: [makeI18n(), router],
		},
	});
	return { wrapper, router };
}

describe("EndpointsView", () => {
	beforeEach(() => {
		localStorage.clear();
		vi.restoreAllMocks();
	});

	it("displays only the 4 mounted gateway endpoints", async () => {
		const { wrapper } = await mountEndpoints();
		const rows = wrapper.findAll('[data-testid="endpoint-row"]');
		const paths = rows.map((row) => row.text());

		expect(rows).toHaveLength(4);
		expect(paths.some((t) => t.includes("/chat/completions"))).toBe(true);
		expect(paths.some((t) => t.includes("/responses"))).toBe(true);
		expect(paths.some((t) => t.includes("/messages"))).toBe(true);
		expect(paths.some((t) => t.includes("/models"))).toBe(true);

		const text = wrapper.text();
		for (const unmounted of [
			"/embeddings",
			"/images/generations",
			"/audio/transcriptions",
			"/audio/speech",
			"/files",
			"/batches",
		]) {
			expect(text).not.toContain(unmounted);
		}
	});

	it("edits and resets the base URL inline without calling window.prompt", async () => {
		const promptSpy = vi.spyOn(window, "prompt").mockImplementation(() => null);
		const { wrapper } = await mountEndpoints();

		await wrapper.get('[data-testid="base-url-edit"]').trigger("click");
		expect(promptSpy).not.toHaveBeenCalled();

		const input = wrapper.get('[data-testid="base-url-input"]');
		await input.setValue("https://rook.example.com/v1");
		await wrapper.get('[data-testid="base-url-edit-form"]').trigger("submit");

		expect(wrapper.get('[data-testid="base-url-value"]').text()).toBe(
			"https://rook.example.com/v1",
		);
		expect(
			wrapper.get('[data-testid="quickstart-code-curl"]').text(),
		).toContain("https://rook.example.com/v1/chat/completions");

		await wrapper.get('[data-testid="base-url-reset"]').trigger("click");
		expect(wrapper.get('[data-testid="base-url-value"]').text()).not.toContain(
			"rook.example.com",
		);
	});

	it("renders tabbed SDK quickstart snippets with fullBaseUrl", async () => {
		const { wrapper } = await mountEndpoints();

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

		const curlCode = wrapper.get('[data-testid="quickstart-code-curl"]').text();
		expect(curlCode).toContain("/v1/chat/completions");
		expect(curlCode).toContain("$ROOK_API_KEY");
	});
});

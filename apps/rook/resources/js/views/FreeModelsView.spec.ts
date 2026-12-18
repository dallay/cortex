import { flushPromises, mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ref } from "vue";
import { createI18n } from "vue-i18n";
import type { ProviderModelsGroup } from "@/lib/api";
import en from "@/locales/en.json";
import FreeModelsView from "./FreeModelsView.vue";

const mockAvailableModels = {
	groups: ref<ProviderModelsGroup[]>([]),
	loading: ref(false),
	error: ref<string | null>(null),
	fetch: vi.fn(),
};

vi.mock("@/composables/useAvailableModels", () => ({
	useAvailableModels: () => mockAvailableModels,
}));

function mountView() {
	return mount(FreeModelsView, {
		global: {
			plugins: [createI18n({ legacy: false, locale: "en", messages: { en } })],
			stubs: {
				RouterLink: { template: "<a><slot /></a>" },
			},
		},
	});
}

describe("FreeModelsView", () => {
	beforeEach(() => {
		mockAvailableModels.groups.value = [
			{
				providerId: "local-ollama",
				providerName: "Local Ollama",
				providerKind: "ollama",
				models: ["qwen3:8b"],
			},
			{
				providerId: "ollama-cloud",
				providerName: "Ollama Cloud",
				providerKind: "ollama-cloud",
				models: ["gpt-oss:20b"],
			},
			{
				providerId: "openrouter",
				providerName: "OpenRouter",
				providerKind: "openrouter",
				models: ["openrouter/free"],
			},
		];
		mockAvailableModels.loading.value = false;
		mockAvailableModels.error.value = null;
		mockAvailableModels.fetch.mockReset().mockResolvedValue(undefined);
	});

	it("shows verified hosted offers and local Ollama models, but not cloud or other providers as local", async () => {
		const wrapper = mountView();
		await flushPromises();

		expect(wrapper.text()).toContain("gemini-3.8-flash");
		expect(wrapper.text()).toContain("gemini-3.6-flash");
		expect(wrapper.text()).toContain("openrouter/free");
		expect(wrapper.text()).toContain("$5");
		expect(wrapper.text()).not.toContain("gpt-oss:20b");

		const localSection = wrapper.find('[data-testid="free-models-local"]');
		expect(localSection.text()).toContain("qwen3:8b");
		expect(localSection.text()).not.toContain("gpt-oss:20b");
		expect(localSection.text()).not.toContain("openrouter/free");
		expect(mockAvailableModels.fetch).toHaveBeenCalledOnce();
	});

	it("shows one actionable empty state when filtering local models without an active Ollama model", async () => {
		mockAvailableModels.groups.value = [];
		const wrapper = mountView();
		await flushPromises();

		await wrapper.find('[data-testid="free-model-category"]').setValue("local");
		await flushPromises();

		expect(wrapper.text()).toContain(
			"No models from active Ollama connections",
		);
		expect(wrapper.text()).toContain("Add an Ollama connection");
		expect(wrapper.text()).not.toContain(
			"No catalog entries match your search and filters.",
		);
	});

	it("keeps hosted offers visible while local models are loading", async () => {
		mockAvailableModels.groups.value = [];
		mockAvailableModels.loading.value = true;
		const wrapper = mountView();
		await flushPromises();

		expect(wrapper.text()).toContain("gemini-3.8-flash");
		expect(wrapper.text()).toContain(
			"Loading models from active Ollama connections…",
		);
		expect(wrapper.text()).not.toContain(
			"No models from active Ollama connections",
		);
	});

	it("associates accessible labels with the search and native filters", async () => {
		const wrapper = mountView();
		await flushPromises();

		expect(wrapper.find("fieldset > legend").text()).toBe("Catalog filters");
		for (const id of [
			"free-model-search",
			"free-model-category",
			"free-model-provider",
		]) {
			expect(wrapper.find(`label[for="${id}"]`).exists()).toBe(true);
			expect(wrapper.find(`#${id}`).exists()).toBe(true);
		}
	});

	it("filters hosted offers by access type, provider and model search", async () => {
		const wrapper = mountView();
		await flushPromises();

		await wrapper
			.find('[data-testid="free-model-category"]')
			.setValue("hosted");
		expect(wrapper.find('[data-testid="free-models-hosted"]').exists()).toBe(
			true,
		);
		expect(
			wrapper.find('[data-testid="free-models-promotional"]').exists(),
		).toBe(false);
		expect(wrapper.find('[data-testid="free-models-local"]').exists()).toBe(
			false,
		);

		await wrapper.find('[data-testid="free-model-category"]').setValue("all");
		await wrapper
			.find('[data-testid="free-model-provider"]')
			.setValue("openrouter");
		await wrapper
			.find('[data-testid="free-model-search"]')
			.setValue("gemma-4-26b");

		expect(wrapper.findAll('[data-testid^="free-model-offer-"]')).toHaveLength(
			1,
		);
		expect(wrapper.text()).toContain("google/gemma-4-26b-a4b-it:free");
		expect(wrapper.text()).not.toContain("gemini-3.8-flash");
		expect(
			wrapper.find('[data-testid="free-models-promotional"]').exists(),
		).toBe(false);
	});

	it("shows official source and verification date on hosted offers", async () => {
		const wrapper = mountView();
		await flushPromises();

		const geminiOffer = wrapper.find(
			'[data-testid="free-model-offer-gemini-3.8-flash"]',
		);
		expect(geminiOffer.text()).toContain("Source checked 2026-12-18");
		expect(
			geminiOffer
				.find('a[href="https://ai.google.dev/gemini-api/docs/pricing"]')
				.exists(),
		).toBe(true);
		expect(
			geminiOffer
				.find('a[href="https://ai.google.dev/gemini-api/docs/pricing"]')
				.attributes("rel"),
		).toBe("noopener noreferrer");
	});

	it("keeps curated offers visible when local models fail and retries without exposing the error body", async () => {
		mockAvailableModels.groups.value = [];
		mockAvailableModels.error.value =
			"provider response included a sensitive value";
		const wrapper = mountView();
		await flushPromises();

		expect(wrapper.text()).toContain("gemini-3.8-flash");
		expect(wrapper.text()).toContain(
			"Could not load Ollama models. Curated provider offers are still available.",
		);
		expect(wrapper.text()).not.toContain("sensitive value");

		await wrapper
			.find('[data-testid="free-models-local"] button')
			.trigger("click");
		expect(mockAvailableModels.fetch).toHaveBeenCalledTimes(2);
	});
});

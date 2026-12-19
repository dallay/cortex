import { flushPromises, mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ref } from "vue";
import { createI18n } from "vue-i18n";
import type { ProviderModelsGroup } from "@/lib/api";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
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

function mountView(locale: "en" | "es" = "en") {
	return mount(FreeModelsView, {
		global: {
			plugins: [createI18n({ legacy: false, locale, messages: { en, es } })],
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

	it("labels Ollama catalog models as unverified suggestions, not installed models", async () => {
		const wrapper = mountView();
		await flushPromises();

		expect(wrapper.text()).toContain("gemini-3.8-flash");
		expect(wrapper.text()).toContain("gemini-3.6-flash");
		expect(wrapper.text()).toContain("openrouter/free");
		expect(wrapper.text()).toContain("$5");
		expect(wrapper.text()).not.toContain("gpt-oss:20b");

		const localSection = wrapper.find('[data-testid="free-models-local"]');
		expect(localSection.text()).toContain("Ollama catalog suggestions");
		expect(localSection.text()).toContain(
			"Rook does not verify which models are installed on this server.",
		);
		expect(localSection.text()).toContain(
			"Suggested for Local Ollama — installation not verified",
		);
		expect(localSection.text()).not.toContain("Available from Local Ollama");
		expect(localSection.text()).toContain("qwen3:8b");
		expect(localSection.text()).not.toContain("gpt-oss:20b");
		expect(localSection.text()).not.toContain("openrouter/free");
		expect(mockAvailableModels.fetch).toHaveBeenCalledOnce();
	});

	it("translates the Ollama catalog guidance into Spanish", async () => {
		const wrapper = mountView("es");
		await flushPromises();

		const localSection = wrapper.find('[data-testid="free-models-local"]');
		expect(localSection.text()).toContain("Sugerencias del catálogo de Ollama");
		expect(localSection.text()).toContain(
			"Rook no verifica qué modelos están instalados en este servidor.",
		);
		expect(localSection.text()).toContain(
			"Sugerido para Local Ollama — instalación no verificada",
		);
	});

	it("shows one actionable empty state when filtering local models without an active Ollama model", async () => {
		mockAvailableModels.groups.value = [];
		const wrapper = mountView();
		await flushPromises();

		await wrapper.find('[data-testid="free-model-category"]').setValue("local");
		await flushPromises();

		expect(wrapper.text()).toContain("No active Ollama connections");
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
		expect(wrapper.text()).toContain("Loading Ollama catalog suggestions…");
		expect(wrapper.text()).not.toContain("No active Ollama connections");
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
		expect(wrapper.find('[data-testid="free-models-local"]').exists()).toBe(
			false,
		);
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
			"Could not load Ollama connection suggestions. Curated provider offers are still available.",
		);
		expect(wrapper.text()).not.toContain("sensitive value");

		await wrapper
			.find('[data-testid="free-models-local"] button')
			.trigger("click");
		expect(mockAvailableModels.fetch).toHaveBeenCalledTimes(2);
	});
});

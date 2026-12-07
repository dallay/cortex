import { afterEach, describe, expect, it, vi } from "vitest";
import { useProviderDescriptors } from "@/composables/useProviderDescriptors";
import { useApi } from "@/lib/api";

vi.mock("@/config/providerCatalog", async (importOriginal) => {
	const original =
		await importOriginal<typeof import("@/config/providerCatalog")>();
	return {
		...original,
		findCatalogEntry: (kind: string) => {
			const entry = original.findCatalogEntry(kind);
			return kind === "openai" ? { ...entry, enabled: false } : entry;
		},
	};
});

describe("useProviderDescriptors", () => {
	afterEach(() => vi.restoreAllMocks());

	it("loads descriptors and includes provider IDs absent from presentation metadata", async () => {
		vi.spyOn(useApi(), "getProviderDescriptors").mockResolvedValue([
			{
				id: "future-provider",
				label: "Future Provider",
				category: "other",
				protocol: "openAiChat",
				authKinds: ["apiKey"],
				capabilityCeiling: {
					tools: "unknown",
					vision: "unknown",
					reasoning: "unknown",
					streaming: "unknown",
					contextTokens: null,
				},
				supportsOAuth: false,
				iconKey: "future-provider",
			},
		]);
		const state = useProviderDescriptors();
		await state.fetch();
		expect(state.catalog.value.map((item) => item.kind)).toEqual([
			"future-provider",
		]);
		expect(state.catalog.value[0].label).toBe("Future Provider");
		expect(state.catalog.value[0].enabled).toBe(true);
		expect(state.loading.value).toBe(false);
		expect(state.error.value).toBeNull();
	});

	it("hides disabled catalog entries without removing API descriptors", async () => {
		vi.spyOn(useApi(), "getProviderDescriptors").mockResolvedValue([
			{
				id: "openai",
				label: "OpenAI",
				category: "api-key",
				protocol: "openAiChat",
				authKinds: ["apiKey"],
				capabilityCeiling: {
					tools: "unknown",
					vision: "unknown",
					reasoning: "unknown",
					streaming: "unknown",
					contextTokens: null,
				},
				supportsOAuth: false,
				iconKey: "openai",
			},
			{
				id: "future-provider",
				label: "Future Provider",
				category: "other",
				protocol: "openAiChat",
				authKinds: ["apiKey"],
				capabilityCeiling: {
					tools: "unknown",
					vision: "unknown",
					reasoning: "unknown",
					streaming: "unknown",
					contextTokens: null,
				},
				supportsOAuth: false,
				iconKey: "future-provider",
			},
		]);
		const state = useProviderDescriptors();

		await state.fetch();

		expect(state.catalog.value.map((item) => item.kind)).toEqual([
			"future-provider",
		]);
		expect(state.descriptors.value.map((item) => item.id)).toEqual([
			"openai",
			"future-provider",
		]);
	});

	it("maps descriptor identity, icon key, and OAuth credential support", async () => {
		vi.spyOn(useApi(), "getProviderDescriptors").mockResolvedValue([
			{
				id: "openai-compatible",
				label: "OpenAI Compatible",
				category: "compatible",
				protocol: "openAiChat",
				authKinds: ["apiKey", "oauth"],
				capabilityCeiling: {
					tools: "unknown",
					vision: "unknown",
					reasoning: "unknown",
					streaming: "unknown",
					contextTokens: null,
				},
				supportsOAuth: false,
				iconKey: "openai",
			},
		]);
		const state = useProviderDescriptors();
		await state.fetch();
		expect(state.catalog.value[0]).toMatchObject({
			kind: "openai-compatible",
			label: "OpenAI Compatible",
			iconKey: "openai",
			supportsOAuth: false,
			authTypes: ["apikey"],
			enabled: true,
		});
	});

	it.each([["oauth"], ["apiKey", "oauth"]])(
		"maps accepted authentication types including apiKey and oauth: %s",
		async (...authKinds) => {
			vi.spyOn(useApi(), "getProviderDescriptors").mockResolvedValue([
				{
					id: "future-provider",
					label: "Future Provider",
					category: "other",
					protocol: "openAiChat",
					authKinds,
					supportsOAuth: true,
					iconKey: "future-provider",
					capabilityCeiling: {
						tools: "unknown",
						vision: "unknown",
						reasoning: "unknown",
						streaming: "unknown",
						contextTokens: null,
					},
				},
			]);
			const state = useProviderDescriptors();
			await state.fetch();
			expect(state.catalog.value[0].authTypes).toEqual(
				authKinds.map((kind) => (kind === "apiKey" ? "apikey" : kind)),
			);
		},
	);

	it("exposes request errors and clears loading state", async () => {
		vi.spyOn(useApi(), "getProviderDescriptors").mockRejectedValue(
			new Error("not authorized"),
		);
		const state = useProviderDescriptors();
		await state.fetch();
		expect(state.error.value).toBe("not authorized");
		expect(state.loading.value).toBe(false);
	});
});

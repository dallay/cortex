import { describe, expect, it } from "vitest";
import {
	HOSTED_FREE_MODELS,
	PROMOTIONAL_CREDITS,
} from "@/config/freeModelCatalog";

describe("free model catalog data", () => {
	it("keeps the verified Gemini free-tier model IDs", () => {
		const geminiIds = HOSTED_FREE_MODELS.filter(
			(model) => model.providerKind === "gemini",
		)
			.map((model) => model.modelId)
			.sort();

		expect(geminiIds).toEqual(["gemini-3.6-flash", "gemini-3.8-flash"]);
	});

	it("keeps the verified OpenRouter text-model snapshot", () => {
		const openRouterIds = HOSTED_FREE_MODELS.filter(
			(model) => model.providerKind === "openrouter",
		)
			.map((model) => model.modelId)
			.sort();

		expect(openRouterIds).toEqual(
			[
				"scaledown/toolcall-fast:free",
				"~recursive/flint-latest:free",
				"recursive/flint-v1.1:free",
				"scaledown/toolcall:free",
				"liquid/lfm-3-1.7b:free",
				"nvidia/nemotron-3.5-super-vl:free",
				"~z-ai/glm-latest:free",
				"z-ai/glm-5.3:free",
				"nvidia/nemotron-3.5-lightning:free",
				"nvidia/nemotron-3-ultra-550b-a55b:free",
				"nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
				"google/gemma-4-26b-a4b-it:free",
				"google/gemma-4-31b-it:free",
				"openrouter/free",
			].sort(),
		);
	});

	it("records official evidence and a verification date for every offer", () => {
		for (const offer of [...HOSTED_FREE_MODELS, ...PROMOTIONAL_CREDITS]) {
			const source = new URL(offer.sourceUrl);
			expect(source.protocol).toBe("https:");
			expect(offer.verifiedAt).toMatch(/^\d{4}-\d{2}-\d{2}$/);
			expect(offer.providerKind).not.toBe("ollama-cloud");
			if (offer.providerKind === "openrouter") {
				expect(source.pathname).toBe(
					`/models/${offer.modelId.replace(/:free$/, "%3Afree")}`,
				);
			}
			expect(source.hostname).toBe(
				{
					gemini: "ai.google.dev",
					openrouter: "openrouter.ai",
					cerebras: "inference-docs.cerebras.ai",
				}[offer.providerKind],
			);
		}
	});

	it("keeps the Cerebras signup credit at provider scope", () => {
		expect(PROMOTIONAL_CREDITS).toEqual([
			expect.objectContaining({
				providerKind: "cerebras",
				creditUsd: 5,
				scope: "all-public-models",
				requiresVerifiedPaymentMethod: true,
				expiresAfterDays: 30,
			}),
		]);
	});
});

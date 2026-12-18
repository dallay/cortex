export interface HostedFreeModel {
	providerKind: "gemini" | "openrouter";
	modelId: string;
	modelName: string;
	sourceUrl: string;
	modelUrl?: string;
	verifiedAt: string;
}

export interface PromotionalCreditOffer {
	providerKind: "cerebras";
	creditUsd: number;
	scope: "all-public-models";
	requiresVerifiedPaymentMethod: boolean;
	expiresAfterDays: number;
	sourceUrl: string;
	verifiedAt: string;
}

const VERIFIED_AT = "2026-12-18";
const GEMINI_PRICING_URL = "https://ai.google.dev/gemini-api/docs/pricing";
const OPENROUTER_MODEL_BASE_URL = "https://openrouter.ai/models/";

function openRouterModelUrl(modelId: string): string {
	const encodedModelId = modelId.replace(/:free$/, "%3Afree");
	return `${OPENROUTER_MODEL_BASE_URL}${encodedModelId}`;
}

export const HOSTED_FREE_MODELS: readonly HostedFreeModel[] = [
	{
		providerKind: "gemini",
		modelId: "gemini-3.8-flash",
		modelName: "Gemini 3.8 Flash",
		sourceUrl: GEMINI_PRICING_URL,
		modelUrl: "https://ai.google.dev/gemini-api/docs/models/gemini-3.8-flash",
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "gemini",
		modelId: "gemini-3.6-flash",
		modelName: "Gemini 3.6 Flash",
		sourceUrl: GEMINI_PRICING_URL,
		modelUrl: "https://ai.google.dev/gemini-api/docs/models/gemini-3.6-flash",
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "scaledown/toolcall-fast:free",
		modelName: "ScaleDown: Toolcall Fast (free)",
		sourceUrl: openRouterModelUrl("scaledown/toolcall-fast:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "~recursive/flint-latest:free",
		modelName: "Recursive: Flint Latest (free)",
		sourceUrl: openRouterModelUrl("~recursive/flint-latest:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "recursive/flint-v1.1:free",
		modelName: "Recursive: Flint 1.1 (free)",
		sourceUrl: openRouterModelUrl("recursive/flint-v1.1:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "scaledown/toolcall:free",
		modelName: "ScaleDown: Toolcall (free)",
		sourceUrl: openRouterModelUrl("scaledown/toolcall:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "liquid/lfm-3-1.7b:free",
		modelName: "LiquidAI: LFM3-1.7B (free)",
		sourceUrl: openRouterModelUrl("liquid/lfm-3-1.7b:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "nvidia/nemotron-3.5-super-vl:free",
		modelName: "NVIDIA: Nemotron 3.5 Super VL (free)",
		sourceUrl: openRouterModelUrl("nvidia/nemotron-3.5-super-vl:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "~z-ai/glm-latest:free",
		modelName: "Z.ai: GLM Latest (free)",
		sourceUrl: openRouterModelUrl("~z-ai/glm-latest:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "z-ai/glm-5.3:free",
		modelName: "Z.ai: GLM 5.3 (free)",
		sourceUrl: openRouterModelUrl("z-ai/glm-5.3:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "nvidia/nemotron-3.5-lightning:free",
		modelName: "NVIDIA: Nemotron 3.5 Lightning (free)",
		sourceUrl: openRouterModelUrl("nvidia/nemotron-3.5-lightning:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "nvidia/nemotron-3-ultra-550b-a55b:free",
		modelName: "NVIDIA: Nemotron 3 Ultra 550B A55B (free)",
		sourceUrl: openRouterModelUrl("nvidia/nemotron-3-ultra-550b-a55b:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
		modelName: "NVIDIA: Nemotron 3 Nano Omni 30B A3B Reasoning (free)",
		sourceUrl: openRouterModelUrl(
			"nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
		),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "google/gemma-4-26b-a4b-it:free",
		modelName: "Google: Gemma 4 26B A4B (free)",
		sourceUrl: openRouterModelUrl("google/gemma-4-26b-a4b-it:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "google/gemma-4-31b-it:free",
		modelName: "Google: Gemma 4 31B (free)",
		sourceUrl: openRouterModelUrl("google/gemma-4-31b-it:free"),
		verifiedAt: VERIFIED_AT,
	},
	{
		providerKind: "openrouter",
		modelId: "openrouter/free",
		modelName: "Free Models Router",
		sourceUrl: openRouterModelUrl("openrouter/free"),
		verifiedAt: VERIFIED_AT,
	},
];

export const PROMOTIONAL_CREDITS: readonly PromotionalCreditOffer[] = [
	{
		providerKind: "cerebras",
		creditUsd: 5,
		scope: "all-public-models",
		requiresVerifiedPaymentMethod: true,
		expiresAfterDays: 30,
		sourceUrl: "https://inference-docs.cerebras.ai/pricing",
		verifiedAt: VERIFIED_AT,
	},
];

export const FREE_MODEL_PROVIDER_NOTICES = {
	gemini: "freeModels.providerNotices.gemini",
	openrouter: "freeModels.providerNotices.openrouter",
} as const;

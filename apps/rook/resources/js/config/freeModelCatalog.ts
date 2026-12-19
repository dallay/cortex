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
type OpenRouterFreeModelDefinition = readonly [
	modelId: string,
	modelName: string,
];

const OPENROUTER_FREE_MODEL_DEFINITIONS: readonly OpenRouterFreeModelDefinition[] =
	[
		["scaledown/toolcall-fast:free", "ScaleDown: Toolcall Fast (free)"],
		["~recursive/flint-latest:free", "Recursive: Flint Latest (free)"],
		["recursive/flint-v1.1:free", "Recursive: Flint 1.1 (free)"],
		["scaledown/toolcall:free", "ScaleDown: Toolcall (free)"],
		["liquid/lfm-3-1.7b:free", "LiquidAI: LFM3-1.7B (free)"],
		[
			"nvidia/nemotron-3.5-super-vl:free",
			"NVIDIA: Nemotron 3.5 Super VL (free)",
		],
		["~z-ai/glm-latest:free", "Z.ai: GLM Latest (free)"],
		["z-ai/glm-5.3:free", "Z.ai: GLM 5.3 (free)"],
		[
			"nvidia/nemotron-3.5-lightning:free",
			"NVIDIA: Nemotron 3.5 Lightning (free)",
		],
		[
			"nvidia/nemotron-3-ultra-550b-a55b:free",
			"NVIDIA: Nemotron 3 Ultra 550B A55B (free)",
		],
		[
			"nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
			"NVIDIA: Nemotron 3 Nano Omni 30B A3B Reasoning (free)",
		],
		["google/gemma-4-26b-a4b-it:free", "Google: Gemma 4 26B A4B (free)"],
		["google/gemma-4-31b-it:free", "Google: Gemma 4 31B (free)"],
		["openrouter/free", "Free Models Router"],
	];

function openRouterModelUrl(modelId: string): string {
	const encodedModelId = modelId.replace(/:free$/, "%3Afree");
	return `${OPENROUTER_MODEL_BASE_URL}${encodedModelId}`;
}

function createOpenRouterFreeModel([
	modelId,
	modelName,
]: OpenRouterFreeModelDefinition): HostedFreeModel {
	return {
		providerKind: "openrouter",
		modelId,
		modelName,
		sourceUrl: openRouterModelUrl(modelId),
		verifiedAt: VERIFIED_AT,
	};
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
	...OPENROUTER_FREE_MODEL_DEFINITIONS.map(createOpenRouterFreeModel),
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

/**
 * Provider catalog — static metadata for every supported `ProviderKind`.
 *
 * This module is the **single source of truth** for the TS-level
 * `ProviderKind` and `AuthType` unions (mirroring the backend
 * `crates/shared-kernel` and `crates/rook-core` enums) and for the
 * per-kind icon asset and vendor URL.
 *
 * The catalog is consumed by:
 *   - `useProviderCatalog()` — derived composable that joins static
 *     metadata with the live connection list (`useProviders`) and the
 *     available-models list (`useAvailableModels`).
 *   - `ProviderIcon.vue` — reads `iconFile` and renders the branded
 *     asset at `/providers/<iconFile>`.
 *   - `ProviderCatalogCard.vue` — uses `ProviderIcon` (lazy) and the
 *     i18n display name.
 *   - `ProviderDetailsView.vue` — uses `displayNameKey` and `brandUrl`
 *     to render the title-as-link header.
 *   - `router/index.ts` — derives the valid `:providerKind` set from
 *     `PROVIDER_KINDS.map(p => p.kind)`. Adding a new kind now
 *     requires no router change.
 *
 * The `iconFile` field is the basename (e.g. `openai.svg`,
 * `anthropic.png`) under `apps/rook/dashboard/public/providers/`.
 * Both SVG and PNG are supported — the icon is rendered as `<img>`,
 * so the browser caches it.
 *
 * `brandUrl` is frontend-only metadata (no wire change, no i18n key
 * — URLs are not translatable). It is optional so future kinds
 * without a vendor page stay compile-safe.
 */

/** Backend `ProviderKind` enum (6 values). Ollama Cloud shares the
 *  same provider implementation as local Ollama — it differs only in
 *  the base URL (`https://ollama.com`) and the required Bearer auth
 *  token. Split out at the enum level so the dashboard, route
 *  resolution, and connection list treat them as separate kinds. */
/** Provider identifiers are owned by the backend descriptor table. */
export type ProviderKind = string;

/** Backend `AuthType` enum (2 values, stable for v1 — OAuth is gated). */
export type AuthType = "apikey" | "oauth";

/** Coarse grouping used by the catalog view (filters + section headers). */
export type CategoryKind =
	| "compatible"
	| "oauth"
	| "ide"
	| "api-key"
	| "free"
	| "local"
	| "other";

/** Single static entry in the provider catalog. */
export interface CatalogEntry {
	/** Stable identifier (matches backend `ProviderKind`). */
	readonly kind: ProviderKind;
	/** Whether this provider appears in the dashboard. Defaults to enabled. */
	readonly enabled?: boolean;
	/** i18n key for the display name (e.g. `'providers.kind.openai.name'`). */
	readonly displayNameKey: string;
	/** Grouping for the catalog view. */
	readonly category: CategoryKind;
	/** Default base URL (overridable in the connection form). */
	readonly defaultBaseUrl: string;
	/**
	 * Whether the user can override `defaultBaseUrl` in the connection
	 * form. `false` for managed-cloud providers whose endpoint is
	 * fixed by the vendor (Ollama Cloud). The base URL is still sent
	 * to the backend — the field is just hidden, not removed from
	 * the request payload — so behavior is unchanged if a deployer
	 * ever needs to override (e.g. enterprise proxy).
	 */
	readonly baseUrlEditable?: boolean;
	/**
	 * Branded icon asset basename under `public/providers/`
	 * (e.g. `groq.svg`). Only required for kinds not covered by the
	 * Iconify / Simple Icons bundle. `ProviderIcon.vue` checks
	 * `ICONIFY_MAP` first; this field is only read when the kind has
	 * no Iconify entry (currently: `groq`, `ollama-cloud`).
	 */
	readonly iconFile?: string;
	/**
	 * Link to the provider's official site — used by the detail view
	 * to render the page title as an external link. Optional so future
	 * kinds without a public vendor page stay compile-safe.
	 */
	readonly brandUrl?: string;
	/** Auth types this provider supports. */
	readonly authTypes: readonly AuthType[];
	/** i18n key for the description shown on the catalog card. */
	readonly descriptionKey: string;
	/** Optional link to the provider's documentation. */
	readonly docsUrl?: string;
	/**
	 * Default models shown in the "Suggested models" section of the
	 * connection modal. Empty for self-hosted providers (e.g. Ollama
	 * pulls from the local server on demand).
	 */
	readonly defaultModels: readonly string[];
}

/**
 * Shared defaults for API-key cloud providers.
 * Spread into entries to avoid repeating the same two fields —
 * Sonar-flagged duplication with zero information content.
 */
const API_KEY_DEFAULTS = {
	category: "api-key",
	authTypes: ["apikey"],
} as const;

const OTHER_DEFAULTS = {
	category: "other",
	authTypes: ["apikey"],
} as const;

/**
 * The full provider catalog. Order follows the category order defined
 * by the backend: compatible first, then OAuth, API-key, local, other.
 * This array provides presentation metadata (icons, brand URLs, default
 * models) that the backend does not carry. The authoritative category
 * comes from the backend `ProviderDescriptor.category` field.
 */
export const PROVIDER_KINDS: readonly CatalogEntry[] = [
	// Compatible providers
	{
		kind: "openai-compatible",
		category: "compatible",
		displayNameKey: "providers.kind.openaiCompatible.name",
		defaultBaseUrl: "",
		authTypes: ["apikey"],
		descriptionKey: "providers.kind.openaiCompatible.description",
		defaultModels: [],
	},
	{
		kind: "anthropic-compatible",
		category: "compatible",
		displayNameKey: "providers.kind.anthropicCompatible.name",
		defaultBaseUrl: "",
		authTypes: ["apikey"],
		descriptionKey: "providers.kind.anthropicCompatible.description",
		defaultModels: [],
	},
	// OAuth providers
	{
		kind: "openai-codex",
		category: "oauth",
		displayNameKey: "providers.kind.openaiCodex.name",
		defaultBaseUrl: "",
		authTypes: ["apikey"],
		descriptionKey: "providers.kind.openaiCodex.description",
		defaultModels: [],
	},
	{
		kind: "azure-openai",
		category: "oauth",
		defaultBaseUrl: "",
		authTypes: ["apikey", "oauth"],
		displayNameKey: "providers.kind.azureOpenai.name",
		brandUrl: "https://azure.microsoft.com/products/ai-services/openai-service",
		descriptionKey: "providers.kind.azureOpenai.description",
		docsUrl: "https://learn.microsoft.com/azure/ai-services/openai/",
		defaultModels: [],
	},
	// API Key providers
	{
		kind: "openai",
		...API_KEY_DEFAULTS,
		displayNameKey: "providers.kind.openai.name",
		defaultBaseUrl: "https://api.openai.com/v1",
		iconFile: "openai.svg",
		brandUrl: "https://platform.openai.com/api-keys",
		descriptionKey: "providers.kind.openai.description",
		docsUrl: "https://platform.openai.com/docs",
		defaultModels: [
			"gpt-4o",
			"gpt-4o-mini",
			"gpt-4-turbo",
			"o1-preview",
			"o1-mini",
		],
	},
	{
		kind: "anthropic",
		...API_KEY_DEFAULTS,
		displayNameKey: "providers.kind.anthropic.name",
		defaultBaseUrl: "https://api.anthropic.com",
		iconFile: "anthropic.png",
		brandUrl: "https://console.anthropic.com/settings/keys",
		descriptionKey: "providers.kind.anthropic.description",
		docsUrl: "https://docs.anthropic.com",
		defaultModels: [
			"claude-3-5-sonnet-latest",
			"claude-3-5-haiku-latest",
			"claude-3-opus-latest",
		],
	},
	{
		kind: "gemini",
		...API_KEY_DEFAULTS,
		authTypes: ["apikey", "oauth"] as const,
		displayNameKey: "providers.kind.gemini.name",
		defaultBaseUrl: "https://generativelanguage.googleapis.com",
		iconFile: "gemini.svg",
		brandUrl: "https://aistudio.google.com/apikey",
		descriptionKey: "providers.kind.gemini.description",
		docsUrl: "https://ai.google.dev/gemini-api/docs",
		defaultModels: [
			"gemini-2.0-flash-exp",
			"gemini-1.5-pro",
			"gemini-1.5-flash",
		],
	},
	{
		kind: "groq",
		...API_KEY_DEFAULTS,
		displayNameKey: "providers.kind.groq.name",
		defaultBaseUrl: "https://api.groq.com/openai/v1",
		iconFile: "groq.svg",
		brandUrl: "https://console.groq.com/keys",
		descriptionKey: "providers.kind.groq.description",
		docsUrl: "https://console.groq.com/docs",
		defaultModels: [
			"llama-3.3-70b-versatile",
			"llama-3.1-8b-instant",
			"mixtral-8x7b-32768",
		],
	},
	{
		kind: "xai",
		...API_KEY_DEFAULTS,
		displayNameKey: "providers.kind.xai.name",
		defaultBaseUrl: "https://api.x.ai/v1",
		descriptionKey: "providers.kind.xai.description",
		docsUrl: "https://docs.x.ai/",
		defaultModels: ["grok-2", "grok-2-mini"],
	},
	{
		kind: "mistral",
		...API_KEY_DEFAULTS,
		displayNameKey: "providers.kind.mistral.name",
		defaultBaseUrl: "https://api.mistral.ai/v1",
		descriptionKey: "providers.kind.mistral.description",
		docsUrl: "https://docs.mistral.ai/",
		defaultModels: [
			"mistral-large-latest",
			"mistral-small-latest",
			"codestral-latest",
		],
	},
	{
		kind: "deepseek",
		...API_KEY_DEFAULTS,
		displayNameKey: "providers.kind.deepseek.name",
		defaultBaseUrl: "https://api.deepseek.com/v1",
		descriptionKey: "providers.kind.deepseek.description",
		docsUrl: "https://api-docs.deepseek.com/",
		defaultModels: ["deepseek-chat", "deepseek-reasoner"],
	},
	{
		kind: "ollama-cloud",
		...API_KEY_DEFAULTS,
		displayNameKey: "providers.kind.ollamaCloud.name",
		defaultBaseUrl: "https://ollama.com",
		baseUrlEditable: false,
		iconFile: "ollama-cloud.svg",
		brandUrl: "https://ollama.com/cloud",
		descriptionKey: "providers.kind.ollamaCloud.description",
		docsUrl: "https://docs.ollama.com/api-reference/chat.md",
		defaultModels: [],
	},
	// Local providers
	{
		kind: "ollama",
		displayNameKey: "providers.kind.ollama.name",
		category: "local",
		defaultBaseUrl: "http://localhost:11434",
		iconFile: "ollama.svg",
		brandUrl: "https://ollama.com",
		authTypes: ["apikey"],
		descriptionKey: "providers.kind.ollama.description",
		docsUrl: "https://github.com/ollama/ollama/blob/main/docs/api.md",
		defaultModels: [],
	},
	// Other providers
	{
		kind: "together",
		...OTHER_DEFAULTS,
		displayNameKey: "providers.kind.together.name",
		defaultBaseUrl: "https://api.together.xyz/v1",
		descriptionKey: "providers.kind.together.description",
		docsUrl: "https://docs.together.ai/",
		defaultModels: ["meta-llama/Llama-3.3-70B-Instruct-Turbo"],
	},
	{
		kind: "fireworks",
		...OTHER_DEFAULTS,
		displayNameKey: "providers.kind.fireworks.name",
		defaultBaseUrl: "https://api.fireworks.ai/inference/v1",
		descriptionKey: "providers.kind.fireworks.description",
		docsUrl: "https://docs.fireworks.ai/",
		defaultModels: ["accounts/fireworks/models/llama-v3p3-70b-instruct"],
	},
	{
		kind: "cerebras",
		...OTHER_DEFAULTS,
		displayNameKey: "providers.kind.cerebras.name",
		defaultBaseUrl: "https://api.cerebras.ai/v1",
		descriptionKey: "providers.kind.cerebras.description",
		docsUrl: "https://docs.cerebras.ai/",
		defaultModels: ["llama3.1-8b", "llama-3.3-70b"],
	},
	{
		kind: "openrouter",
		...OTHER_DEFAULTS,
		displayNameKey: "providers.kind.openrouter.name",
		defaultBaseUrl: "https://openrouter.ai/api/v1",
		descriptionKey: "providers.kind.openrouter.description",
		docsUrl: "https://openrouter.ai/docs",
		defaultModels: ["openai/gpt-4o", "anthropic/claude-sonnet-4"],
	},
	{
		kind: "nan",
		...OTHER_DEFAULTS,
		displayNameKey: "providers.kind.nan.name",
		defaultBaseUrl: "https://api.nan.builders/v1",
		descriptionKey: "providers.kind.nan.description",
		defaultModels: [
			"deepseek-v4-flash",
			"glm5.3",
			"glm5.3-flash",
			"qwen3.8-flash",
			"qwen3.6",
			"mimo-v2.6-flash",
			"gemma4",
		],
	},
] as const;

/** Catalog filter categories — the 3 grouping buckets used by the view. */
export interface CategoryDescriptor {
	readonly kind: CategoryKind;
	readonly displayNameKey: string;
	readonly descriptionKey: string;
}

export const CATEGORIES: readonly CategoryDescriptor[] = [
	{
		kind: "compatible",
		displayNameKey: "providers.category.compatible.name",
		descriptionKey: "providers.category.compatible.description",
	},
	{
		kind: "oauth",
		displayNameKey: "providers.category.oauth.name",
		descriptionKey: "providers.category.oauth.description",
	},
	{
		kind: "ide",
		displayNameKey: "providers.category.ide.name",
		descriptionKey: "providers.category.ide.description",
	},
	{
		kind: "api-key",
		displayNameKey: "providers.category.apiKey.name",
		descriptionKey: "providers.category.apiKey.description",
	},
	{
		kind: "free",
		displayNameKey: "providers.category.free.name",
		descriptionKey: "providers.category.free.description",
	},
	{
		kind: "local",
		displayNameKey: "providers.category.local.name",
		descriptionKey: "providers.category.local.description",
	},
	{
		kind: "other",
		displayNameKey: "providers.category.other.name",
		descriptionKey: "providers.category.other.description",
	},
] as const;

/**
 * Lookup helper — returns the catalog entry for a given `ProviderKind`.
 *
 * @throws if the kind is not in `PROVIDER_KINDS`. This is treated as
 * a caller bug (the kind is either mistyped or a backend enum value
 * the frontend hasn't been updated to recognize).
 */
export function findCatalogEntry(kind: ProviderKind): CatalogEntry {
	const entry = PROVIDER_KINDS.find((p) => p.kind === kind);
	if (!entry) {
		return {
			kind,
			category: "other",
			displayNameKey: "",
			defaultBaseUrl: "",
			authTypes: ["apikey"],
			descriptionKey: "",
			defaultModels: [],
		};
	}
	return entry;
}

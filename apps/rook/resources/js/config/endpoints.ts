/**
 * Available API endpoints in Rook.
 * These are the mounted gateway paths clients can use to connect to Rook.
 *
 * Based on OpenAI-compatible and Anthropic-compatible standards.
 */
export interface Endpoint {
	path: string;
	method: "GET" | "POST";
	descriptionKey: string;
	category: "core" | "utility";
}

export const endpointsConfig = {
	core: [
		{
			path: "/chat/completions",
			method: "POST" as const,
			descriptionKey: "endpoints.chatCompletions",
		},
		{
			path: "/responses",
			method: "POST" as const,
			descriptionKey: "endpoints.responses",
		},
		{
			path: "/messages",
			method: "POST" as const,
			descriptionKey: "endpoints.messages",
		},
	],
	utility: [
		{
			path: "/models",
			method: "GET" as const,
			descriptionKey: "endpoints.models",
		},
	],
} as const;

export type EndpointCategory = keyof typeof endpointsConfig;

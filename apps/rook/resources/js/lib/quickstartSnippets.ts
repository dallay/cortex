/**
 * Copy-ready SDK quickstart snippets targeting Rook's mounted gateway routes.
 *
 * Uses `$ROOK_API_KEY` placeholders so plaintext secrets are never embedded
 * in URLs, localStorage, or browser history.
 */
export type QuickstartTab = "curl" | "python" | "typescript" | "anthropic";

export interface QuickstartSnippetOptions {
	/** OpenAI-compatible base URL including `/v1` (e.g. `http://localhost:3773/v1`). */
	fullBaseUrl: string;
	/** Default model or combo alias shown in the example. */
	model?: string;
}

function stripV1Suffix(url: string): string {
	return url.replace(/\/v1\/?$/, "");
}

export function buildCurlSnippet({
	fullBaseUrl,
	model = "gpt-4o-mini",
}: QuickstartSnippetOptions): string {
	return `curl ${fullBaseUrl}/chat/completions \\
  -H "Content-Type: application/json" \\
  -H "Authorization: Bearer $ROOK_API_KEY" \\
  -d '{
    "model": "${model}",
    "messages": [
      {"role": "user", "content": "Hello from Rook!"}
    ]
  }'`;
}

export function buildPythonOpenAISnippet({
	fullBaseUrl,
	model = "gpt-4o-mini",
}: QuickstartSnippetOptions): string {
	return `import os
from openai import OpenAI

client = OpenAI(
    base_url="${fullBaseUrl}",
    api_key=os.environ["ROOK_API_KEY"],
)

response = client.chat.completions.create(
    model="${model}",
    messages=[{"role": "user", "content": "Hello from Rook!"}],
)

print(response.choices[0].message.content)`;
}

export function buildTypeScriptOpenAISnippet({
	fullBaseUrl,
	model = "gpt-4o-mini",
}: QuickstartSnippetOptions): string {
	return `import OpenAI from "openai";

const client = new OpenAI({
  baseURL: "${fullBaseUrl}",
  apiKey: process.env.ROOK_API_KEY,
});

const response = await client.chat.completions.create({
  model: "${model}",
  messages: [{ role: "user", content: "Hello from Rook!" }],
});

console.log(response.choices[0]?.message?.content);`;
}

export function buildAnthropicSnippet({
	fullBaseUrl,
	model = "claude-sonnet-4-20250514",
}: QuickstartSnippetOptions): string {
	const rootUrl = stripV1Suffix(fullBaseUrl);
	return `import Anthropic from "@anthropic-ai/sdk";

const client = new Anthropic({
  baseURL: "${rootUrl}",
  apiKey: process.env.ROOK_API_KEY,
});

const message = await client.messages.create({
  model: "${model}",
  max_tokens: 1024,
  messages: [{ role: "user", content: "Hello from Rook!" }],
});

console.log(message.content);`;
}

export function buildQuickstartSnippets(
	options: QuickstartSnippetOptions,
): Record<QuickstartTab, string> {
	return {
		curl: buildCurlSnippet(options),
		python: buildPythonOpenAISnippet(options),
		typescript: buildTypeScriptOpenAISnippet(options),
		anthropic: buildAnthropicSnippet(options),
	};
}

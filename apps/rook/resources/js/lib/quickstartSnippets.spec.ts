import { describe, expect, it } from "vitest";
import {
	buildAnthropicSnippet,
	buildCurlSnippet,
	buildPythonOpenAISnippet,
	buildQuickstartSnippets,
	buildTypeScriptOpenAISnippet,
} from "./quickstartSnippets";

describe("quickstartSnippets", () => {
	const fullBaseUrl = "https://rook.example.com/v1";

	it("builds curl snippet targeting /chat/completions with fullBaseUrl", () => {
		const snippet = buildCurlSnippet({ fullBaseUrl });
		expect(snippet).toContain("https://rook.example.com/v1/chat/completions");
		expect(snippet).toContain("Authorization: Bearer $ROOK_API_KEY");
	});

	it("builds Python OpenAI SDK snippet with fullBaseUrl", () => {
		const snippet = buildPythonOpenAISnippet({ fullBaseUrl });
		expect(snippet).toContain('base_url="https://rook.example.com/v1"');
		expect(snippet).toContain('os.environ["ROOK_API_KEY"]');
	});

	it("builds TypeScript OpenAI SDK snippet with fullBaseUrl", () => {
		const snippet = buildTypeScriptOpenAISnippet({ fullBaseUrl });
		expect(snippet).toContain('baseURL: "https://rook.example.com/v1"');
		expect(snippet).toContain("process.env.ROOK_API_KEY");
	});

	it("builds Anthropic SDK snippet stripping /v1 suffix", () => {
		const snippet = buildAnthropicSnippet({ fullBaseUrl });
		expect(snippet).toContain('baseURL: "https://rook.example.com"');
		expect(snippet).toContain("client.messages.create");
	});

	it("returns all four quickstart tabs", () => {
		const snippets = buildQuickstartSnippets({ fullBaseUrl });
		expect(Object.keys(snippets)).toEqual([
			"curl",
			"python",
			"typescript",
			"anthropic",
		]);
	});
});

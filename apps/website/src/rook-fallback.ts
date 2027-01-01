/** The non-streaming virtual_combo_fallback_ordered gateway test scenario. */
export const rookFallback = {
	command:
		"cargo test --locked -p rook --test gateway_e2e virtual_combo_fallback_ordered -- --exact",
	source:
		"https://github.com/dallay/cortex/blob/main/apps/rook/tests/gateway_e2e.rs",
	request: {
		model: "rook/e2e",
		messages: [{ role: "user", content: "hi" }],
		stream: false,
	},
	steps: [
		{
			label: "OpenAI adapter",
			result: "HTTP 500",
			status: "The primary OpenAI fixture returns HTTP 500.",
		},
		{
			label: "Anthropic adapter",
			result: "HTTP 200",
			status: "The backup Anthropic fixture returns HTTP 200.",
		},
		{
			label: "Client receives a reply",
			result: "HTTP 200",
			status: "Rook returns HTTP 200 to the client.",
		},
	],
	reply: "fallback reply",
} as const;

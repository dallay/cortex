import process from "node:process";
import { expect, type Page, test } from "@playwright/test";

const ADMIN_PASSWORD = process.env.ADMIN_PASSWORD ?? "Admin123!234";

// ---------------------------------------------------------------------------
// Helper — login once per describe block
// ---------------------------------------------------------------------------

async function loginIfNeeded(page: Page) {
	// Use a relative path so it resolves correctly against baseURL (ends with /dashboard/).
	await page.goto(".");
	if (await page.getByRole("textbox", { name: "Password" }).isVisible()) {
		await page.getByRole("textbox", { name: "Password" }).fill(ADMIN_PASSWORD);
		await page.getByRole("button", { name: "Sign in" }).click();
		await expect(page).toHaveURL(/\/dashboard\/$/);
	}
}

interface MockConnection {
	id: string;
	providerKind: string;
	providerRuntimeId: string;
	authType: "apiKey" | "oauth";
	name: string;
	priority: number;
	isActive: boolean;
	config: {
		maxConcurrent: number;
		quotaWindowThresholds: { warning: number; error: number };
		defaultModel: string | null;
		baseUrl: string | null;
		supportedModels: string[];
		apiFormat: string;
	};
	testStatus: {
		status: string;
		lastTestAt: string | null;
		latencyMs: number | null;
		error: string | null;
	};
	createdAt: string;
	updatedAt: string;
}

function makeMockOpenAiConnections(): MockConnection[] {
	return [
		{
			id: "11111111-1111-4111-8111-111111111111",
			providerKind: "openai",
			providerRuntimeId: "openai-primary",
			authType: "apiKey",
			name: "Primary Key",
			priority: 1,
			isActive: true,
			config: {
				maxConcurrent: 10,
				quotaWindowThresholds: { warning: 0.7, error: 0.9 },
				defaultModel: "gpt-4o",
				baseUrl: null,
				supportedModels: [],
				apiFormat: "openai",
			},
			testStatus: {
				status: "active",
				lastTestAt: "2026-12-09T08:00:00Z",
				latencyMs: 85,
				error: null,
			},
			createdAt: "2026-12-01T00:00:00Z",
			updatedAt: "2026-12-09T08:00:00Z",
		},
		{
			id: "22222222-2222-4222-8222-222222222222",
			providerKind: "openai",
			providerRuntimeId: "openai-backup",
			authType: "apiKey",
			name: "Backup Key",
			priority: 2,
			isActive: true,
			config: {
				maxConcurrent: 5,
				quotaWindowThresholds: { warning: 0.7, error: 0.9 },
				defaultModel: "gpt-4o-mini",
				baseUrl: null,
				supportedModels: [],
				apiFormat: "openai",
			},
			testStatus: {
				status: "unhealthy",
				lastTestAt: "2026-12-09T08:05:00Z",
				latencyMs: null,
				error: "401 Unauthorized: invalid API key",
			},
			createdAt: "2026-12-02T00:00:00Z",
			updatedAt: "2026-12-09T08:05:00Z",
		},
		{
			id: "33333333-3333-4333-8333-333333333333",
			providerKind: "openai",
			providerRuntimeId: "openai-staging",
			authType: "apiKey",
			name: "Staging Key",
			priority: 3,
			isActive: false,
			config: {
				maxConcurrent: 2,
				quotaWindowThresholds: { warning: 0.7, error: 0.9 },
				defaultModel: null,
				baseUrl: null,
				supportedModels: [],
				apiFormat: "openai",
			},
			testStatus: {
				status: "neverTested",
				lastTestAt: null,
				latencyMs: null,
				error: null,
			},
			createdAt: "2026-12-03T00:00:00Z",
			updatedAt: "2026-12-09T08:10:00Z",
		},
	];
}

async function mockProviderConnections(
	page: Page,
	getConnections: () => MockConnection[],
) {
	await page.route(
		(url) => /^\/dashboard\/providers(?:\/openai)?\/?$/.test(url.pathname),
		async (route) => {
			// Keep the real Inertia page and replace only the connection fixture.
			const upstream = await route.fetch({ maxRedirects: 0 });
			const contentType = upstream.headers()["content-type"] ?? "";
			if (!upstream.ok()) {
				await route.fulfill({ response: upstream });
				return;
			}
			if (
				upstream.headers()["x-inertia"] === "true" &&
				contentType.includes("application/json")
			) {
				const payload = await upstream.json();
				payload.props.providers = getConnections();
				await route.fulfill({ response: upstream, json: payload });
				return;
			}
			if (contentType.includes("text/html")) {
				const html = await upstream.text();
				const body = html.replace(
					/(<script data-page="app" type="application\/json">)([\s\S]*?)(<\/script>)/,
					(_match, start: string, data: string, end: string) => {
						const payload = JSON.parse(data);
						payload.props.providers = getConnections();
						return (
							start + JSON.stringify(payload).replaceAll("<", "\\u003c") + end
						);
					},
				);
				await route.fulfill({ response: upstream, body });
				return;
			}
			await route.fulfill({ response: upstream });
		},
	);
}

// ---------------------------------------------------------------------------
// Provider Catalog — Ollama Cloud card
// ---------------------------------------------------------------------------

test.describe("Provider Catalog — Ollama Cloud card", () => {
	test.beforeEach(async ({ page }) => {
		await loginIfNeeded(page);
		await page.goto("providers");
	});

	test("renders the compact Ollama Cloud card without an Add button", async ({
		page,
	}) => {
		const card = page.getByTestId("provider-card-ollama-cloud");
		await expect(card).toBeVisible();
		await expect(card.getByText("Ollama Cloud", { exact: true })).toBeVisible();
		await expect(
			card.getByText(/Requires an API key from ollama\.com\/settings\/keys/i),
		).toBeVisible();
		await expect(
			page.getByTestId("provider-card-add-ollama-cloud"),
		).toHaveCount(0);
	});

	test("clicking the Ollama Cloud card opens detail page where Add connection pre-scopes the dialog", async ({
		page,
	}) => {
		await page.getByTestId("provider-card-link-ollama-cloud").click();
		await expect(page).toHaveURL(/\/providers\/ollama-cloud$/);

		await page.getByTestId("add-connection").click();
		await expect(
			page.getByRole("dialog", { name: /Add Ollama Cloud connection/i }),
		).toBeVisible();

		await expect(page.getByTestId("kind-select-trigger")).toHaveCount(0);
		await expect(page.getByRole("textbox", { name: "Base URL" })).toHaveCount(
			0,
		);

		await page.getByRole("textbox", { name: "Display Name" }).fill("Cloud E2E");
		await page.getByRole("textbox", { name: "API Key" }).fill("test-key-e2e");

		// Check what the dialog sends without contacting the provider.
		await page.route("**/api/providers/test-credentials", (route) =>
			route.fulfill({ json: { valid: true, latencyMs: 42, error: null } }),
		);
		const testRequestPromise = page.waitForRequest(
			(req) =>
				req.url().includes("/api/providers/test-credentials") &&
				req.method() === "POST",
			{ timeout: 10_000 },
		);
		await page.getByTestId("test-button").click();
		const testRequest = await testRequestPromise;
		const body = testRequest.postDataJSON() as {
			providerKind: string;
			config: { baseUrl?: string };
		};
		expect(body.providerKind).toBe("ollama-cloud");
		expect(body.config.baseUrl).toBe("https://ollama.com");
	});
});

// ---------------------------------------------------------------------------
// Provider Catalog — connection badges & provider-level toggle
// ---------------------------------------------------------------------------

test.describe("Provider Catalog — connection badges and provider toggle", () => {
	test("shows connection and failed badges, hides toggle when empty, and toggles provider without navigating", async ({
		page,
	}) => {
		await loginIfNeeded(page);

		let connections = makeMockOpenAiConnections();
		const toggleRequests: Array<{ kind: string; isActive: boolean }> = [];

		await mockProviderConnections(page, () => connections);
		await page.route("**/api/providers", async (route) => {
			if (route.request().method() === "GET") {
				await route.fulfill({ json: connections });
				return;
			}
			await route.continue();
		});

		await page.route("**/api/providers/kind/*/active", async (route) => {
			if (route.request().method() === "PUT") {
				const url = new URL(route.request().url());
				const match = /\/api\/providers\/kind\/([^/]+)\/active$/.exec(
					url.pathname,
				);
				const kind = match?.[1] ?? "";
				const body = route.request().postDataJSON() as { isActive: boolean };
				toggleRequests.push({ kind, isActive: body.isActive });
				connections = connections.map((conn) =>
					conn.providerKind === kind
						? { ...conn, isActive: body.isActive }
						: conn,
				);
				await route.fulfill({
					json: connections.filter((conn) => conn.providerKind === kind),
				});
				return;
			}
			await route.continue();
		});

		await page.goto("providers");

		// OpenAI has 3 connections (1 failed) and shows both badges + toggle.
		const openaiCard = page.getByTestId("provider-card-openai");
		await expect(openaiCard).toBeVisible();
		await expect(
			page.getByTestId("provider-card-connections-openai"),
		).toContainText("3 connections");
		await expect(page.getByTestId("provider-card-failed-openai")).toContainText(
			"1 failed",
		);
		const openaiToggle = page.getByTestId("provider-card-toggle-openai");
		await expect(openaiToggle).toBeVisible();
		await expect(openaiToggle).toHaveAttribute("aria-checked", "true");

		// Anthropic has 0 connections -> shows Not configured and no toggle.
		const anthropicCard = page.getByTestId("provider-card-anthropic");
		await expect(anthropicCard).toBeVisible();
		await expect(anthropicCard).toContainText("Not configured");
		await expect(
			page.getByTestId("provider-card-toggle-anthropic"),
		).toHaveCount(0);
		await expect(
			page.getByTestId("provider-card-failed-anthropic"),
		).toHaveCount(0);

		// Disabling OpenAI via the card toggle must NOT navigate away from /providers.
		await openaiToggle.click();
		await expect
			.poll(() => toggleRequests)
			.toEqual([{ kind: "openai", isActive: false }]);
		await expect(page).toHaveURL(/\/providers$/);
		await expect(
			page.getByTestId("provider-card-disabled-openai"),
		).toContainText("Disabled");
		await expect(openaiToggle).toHaveAttribute("aria-checked", "false");

		// Re-enabling OpenAI restores active state.
		await openaiToggle.click();
		await expect
			.poll(() => toggleRequests)
			.toEqual([
				{ kind: "openai", isActive: false },
				{ kind: "openai", isActive: true },
			]);
		await expect(page).toHaveURL(/\/providers$/);
		await expect(page.getByTestId("provider-card-disabled-openai")).toHaveCount(
			0,
		);
		await expect(openaiToggle).toHaveAttribute("aria-checked", "true");
	});
});

// ---------------------------------------------------------------------------
// Provider Details — OmniRoute-style toolbar, filters, Test All & toggle
// ---------------------------------------------------------------------------

test.describe("Provider Details — connection management toolbar", () => {
	test("drills into provider details, filters connections, runs Test All, and toggles provider", async ({
		page,
	}) => {
		await loginIfNeeded(page);

		let connections = makeMockOpenAiConnections();
		const testedIds: string[] = [];
		const togglePayloads: boolean[] = [];

		await mockProviderConnections(page, () => connections);
		await page.route("**/api/providers", async (route) => {
			if (route.request().method() === "GET") {
				await route.fulfill({ json: connections });
				return;
			}
			await route.continue();
		});

		await page.route("**/api/providers/*/test", async (route) => {
			if (route.request().method() === "POST") {
				const url = new URL(route.request().url());
				const match = /\/api\/providers\/([^/]+)\/test$/.exec(url.pathname);
				if (match?.[1]) testedIds.push(match[1]);
				await route.fulfill({
					json: { valid: true, latencyMs: 42, error: null },
				});
				return;
			}
			await route.continue();
		});

		await page.route("**/api/providers/kind/openai/active", async (route) => {
			if (route.request().method() === "PUT") {
				const body = route.request().postDataJSON() as { isActive: boolean };
				togglePayloads.push(body.isActive);
				connections = connections.map((conn) => ({
					...conn,
					isActive: body.isActive,
				}));
				await route.fulfill({ json: connections });
				return;
			}
			await route.continue();
		});

		await page.goto("providers");
		await page.getByTestId("provider-card-link-openai").click();
		await expect(page).toHaveURL(/\/providers\/openai$/);

		// Header displays connection summary, failed badge, and provider toggle.
		await expect(page.getByText("3 connections")).toBeVisible();
		await expect(
			page.getByTestId("provider-details-failed-badge"),
		).toContainText("1 failed");
		await expect(page.getByTestId("provider-details-toggle")).toBeVisible();

		// All 3 connection rows render with priority and copyable ID chips.
		await expect(page.locator('[data-testid^="connection-row-"]')).toHaveCount(
			3,
		);
		await expect(
			page.getByTestId(
				"connection-priority-11111111-1111-4111-8111-111111111111",
			),
		).toHaveText("#1");
		await expect(
			page.getByTestId(
				"connection-copy-id-11111111-1111-4111-8111-111111111111",
			),
		).toContainText("11111111");

		// Filter by Error -> only Backup Key remains.
		await page.getByTestId("connections-filter-error").click();
		await expect(page.locator('[data-testid^="connection-row-"]')).toHaveCount(
			1,
		);
		await expect(page.getByText("Backup Key")).toBeVisible();

		// Filter by Disabled -> only Staging Key remains.
		await page.getByTestId("connections-filter-disabled").click();
		await expect(page.locator('[data-testid^="connection-row-"]')).toHaveCount(
			1,
		);
		await expect(page.getByText("Staging Key")).toBeVisible();

		// Filter by Active -> only Primary Key remains.
		await page.getByTestId("connections-filter-active").click();
		await expect(page.locator('[data-testid^="connection-row-"]')).toHaveCount(
			1,
		);
		await expect(page.getByText("Primary Key")).toBeVisible();

		// Back to All + search by name.
		await page.getByTestId("connections-filter-all").click();
		await page.getByTestId("connections-search").fill("Backup");
		await expect(page.locator('[data-testid^="connection-row-"]')).toHaveCount(
			1,
		);
		await expect(page.getByText("Backup Key")).toBeVisible();
		await page.getByTestId("connections-search").fill("");
		await expect(page.locator('[data-testid^="connection-row-"]')).toHaveCount(
			3,
		);

		// Test All tests all 3 connections.
		await page.getByTestId("test-all-connections").click();
		await expect.poll(() => testedIds.length).toBe(3);

		// Provider-level toggle disables all connections for OpenAI.
		await page.getByTestId("provider-details-toggle").click();
		await expect.poll(() => togglePayloads).toEqual([false]);
	});
});

// ---------------------------------------------------------------------------
// Provider Detail Polish — drill-in, title link, and invalid kind redirect
// ---------------------------------------------------------------------------

test.describe("Provider Detail Polish", () => {
	test.beforeEach(async ({ page }) => {
		await loginIfNeeded(page);
	});

	test("clicking the Ollama Cloud card navigates to /providers/ollama-cloud", async ({
		page,
	}) => {
		await page.goto("providers");
		await page.getByTestId("provider-card-link-ollama-cloud").click();
		await expect(page).toHaveURL(/\/providers\/ollama-cloud$/);
	});

	test("opens the selected provider's OAuth form from its detail view", async ({
		page,
	}) => {
		await page.goto("providers/azure-openai");
		await page.getByTestId("add-connection-oauth").click();

		const dialog = page.getByRole("dialog");
		await expect(dialog.getByTestId("oauth-client-id")).toBeVisible();
		await expect(dialog.getByTestId("kind-select-trigger")).toHaveCount(0);
	});

	test("detail header title link has correct href, target, rel, and aria-label", async ({
		page,
	}) => {
		await page.goto("providers/ollama-cloud");
		const link = page.getByRole("link", {
			name: /Ollama Cloud — opens in new tab/i,
		});
		await expect(link).toBeVisible();
		await expect(link).toHaveAttribute("href", "https://ollama.com/cloud");
		await expect(link).toHaveAttribute("target", "_blank");
		await expect(link).toHaveAttribute("rel", /noopener/);
		await expect(link).toHaveAttribute("rel", /noreferrer/);
	});

	test("invalid kind /providers/foo redirects to /providers", async ({
		page,
	}) => {
		await page.goto("providers/foo");
		await expect(page).toHaveURL(/\/providers$/);
	});
});

test("Codex opens the official browser login without a provider or API key form", async ({
	page,
	context,
}) => {
	await loginIfNeeded(page);
	const authUrl =
		"https://auth.openai.com/oauth/authorize?state=synthetic-test";
	let pending = false;
	await page.route("**/api/codex/accounts", (route) =>
		route.fulfill({
			json: {
				enabled: true,
				accounts: [{ id: "linked-account" }],
				attempt: pending ? { id: "test-attempt", status: "pending" } : null,
			},
		}),
	);
	await page.route("**/api/codex/login", async (route) => {
		pending = true;
		await route.fulfill({ json: { id: "test-attempt", authUrl } });
	});
	// Intercept at context scope: the new tab must never contact the IdP.
	await context.route(authUrl, (route) =>
		route.fulfill({ body: "Synthetic Codex sign-in" }),
	);
	await page.goto("providers");
	await expect(
		page.getByTestId("provider-card-connections-openai-codex"),
	).toContainText("1 connection");
	await page.getByTestId("provider-card-link-openai-codex").click();
	await expect(page).toHaveURL(/\/providers\/openai-codex$/);
	const section = page.getByTestId("codex-accounts-section");
	await expect(section.getByText("Account linked-account")).toBeVisible();
	await expect(page.getByRole("dialog")).toHaveCount(0);
	await expect(section.getByRole("combobox")).toHaveCount(0);
	await page
		.getByRole("button", { name: "Link a ChatGPT account" })
		.first()
		.click();
	const newTab = context.waitForEvent("page");
	await section
		.getByRole("link", { name: "Continue with ChatGPT (new tab)" })
		.click();
	const signIn = await newTab;
	await expect(signIn.getByText("Synthetic Codex sign-in")).toBeVisible();
});

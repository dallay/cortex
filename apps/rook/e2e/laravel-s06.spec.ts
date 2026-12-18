import { expect, test } from "@playwright/test";

type Combo = {
	id: string;
	name: string;
	strategy: "priority";
	steps: Array<{
		providerId: string;
		model: string;
		connectionId: string | null;
		priority: number;
	}>;
	createdAt: string;
	updatedAt: string;
};

test("configures aliases and combos, then inspects and resets resilience", async ({
	page,
}) => {
	const providerId = "primary-connection";
	const providerRuntimeId = "openai-s06-primary";
	const comboId = "combo-s06-fallback";
	const modelAliases: Array<{
		alias: string;
		canonical: string;
		providerId: string | null;
		createdAt: string;
	}> = [];
	const combos: Combo[] = [];
	const comboAliases = new Map<
		string,
		Array<{ alias: string; combo_id: string }>
	>();
	const circuitStates = [
		{
			provider: providerId,
			failures: 1,
			state: "open",
			last_failure: "2026-12-15T12:00:00Z",
			cooldown_until: "2026-12-15T12:01:00Z",
			rate_limit_reset: null,
		},
	];
	let resetCount = 0;

	await page.route("**/login", async (route) => {
		await route.fulfill({
			status: 200,
			contentType: "application/json",
			body: JSON.stringify({ csrf_token: "synthetic-csrf-token" }),
		});
	});
	await page.route("**/health", async (route) => {
		await route.fulfill({
			status: 200,
			contentType: "application/json",
			body: JSON.stringify({
				status: "healthy",
				providers: [],
				cache_stats: {},
			}),
		});
	});
	await page.route("**/api/**", async (route) => {
		const request = route.request();
		const method = request.method();
		const url = new URL(request.url());
		const { pathname } = url;
		const json = (body: unknown, status = 200) =>
			route.fulfill({
				status,
				contentType: "application/json",
				body: JSON.stringify(body),
			});

		if (pathname === "/api/bootstrap/status") {
			return json({ is_initialized: true, admin_user_exists: true });
		}
		if (pathname === "/api/me") {
			return json({ username: "admin", displayName: "Rook Admin" });
		}
		if (pathname === "/api/providers" && method === "GET") {
			return json([
				{
					id: providerId,
					providerKind: "openai",
					providerRuntimeId,
					authType: "apiKey",
					name: "Primary OpenAI",
					priority: 1,
					isActive: true,
					config: { maxConcurrent: 4 },
					testStatus: { status: "active" },
					createdAt: "2026-12-15T12:00:00Z",
					updatedAt: "2026-12-15T12:00:00Z",
				},
			]);
		}
		if (pathname === "/api/models" && method === "GET") {
			return json({
				models: [
					{
						providerId,
						providerName: "Primary OpenAI",
						providerKind: "openai",
						models: ["o1-preview"],
					},
				],
			});
		}
		if (pathname === "/api/models/aliases" && method === "GET") {
			return json(modelAliases);
		}
		if (pathname === "/api/models/aliases" && method === "POST") {
			const payload = request.postDataJSON() as {
				alias: string;
				canonical: string;
				providerId: string | null;
			};
			modelAliases.push({ ...payload, createdAt: "2026-12-15T12:00:00Z" });
			return json({}, 201);
		}
		if (pathname === "/api/combos" && method === "GET") {
			return json({ combos });
		}
		if (pathname === "/api/combos" && method === "POST") {
			const payload = request.postDataJSON() as Omit<
				Combo,
				"id" | "createdAt" | "updatedAt"
			>;
			const now = "2026-12-15T12:00:00Z";
			const combo: Combo = {
				...payload,
				id: comboId,
				createdAt: now,
				updatedAt: now,
			};
			combos.push(combo);
			return json(combo, 201);
		}
		if (pathname === `/api/combos/${comboId}/aliases` && method === "GET") {
			return json(comboAliases.get(comboId) ?? []);
		}
		if (pathname === `/api/combos/${comboId}/aliases` && method === "POST") {
			const payload = request.postDataJSON() as { alias: string };
			const alias = { alias: payload.alias, combo_id: comboId };
			comboAliases.set(comboId, [...(comboAliases.get(comboId) ?? []), alias]);
			return json(alias, 201);
		}
		if (pathname === "/api/resilience" && method === "GET") {
			return json({ circuit_states: circuitStates });
		}
		if (
			pathname === `/api/resilience/${providerId}/reset` &&
			method === "POST"
		) {
			resetCount += 1;
			circuitStates[0] = {
				...circuitStates[0],
				failures: 0,
				state: "closed",
				last_failure: null,
				cooldown_until: null,
			};
			return json({ reset: true });
		}

		return json({ error: "UNEXPECTED_TEST_REQUEST", pathname, method }, 404);
	});

	await page.goto("model-aliases");
	await page.getByTestId("model-alias-input").fill("s06-openai-model");
	await page.getByTestId("model-alias-canonical").fill("o1-preview");
	await page.getByLabel("Provider (optional)").selectOption(providerRuntimeId);
	await page.getByTestId("model-alias-create").click();
	await expect(page.getByText("s06-openai-model")).toBeVisible();

	await page.goto("combos");
	await expect(page.getByTestId("combos-create")).toBeEnabled();
	await page.getByTestId("combos-create").click();
	await page.getByTestId("combo-name").fill("S06 fallback");
	await page.getByTestId("combo-step-provider-0").selectOption(providerId);
	await page.getByTestId("combo-form").locator("button[type=submit]").click();
	await expect(page.getByText("S06 fallback")).toBeVisible();
	await page
		.getByTestId(`combo-alias-input-${comboId}`)
		.fill("rook/s06-fallback");
	await page.getByTestId(`combo-alias-add-${comboId}`).click();
	await expect(page.getByText("rook/s06-fallback")).toBeVisible();

	await page.goto("resilience");
	const circuitRow = page.getByRole("row").filter({ hasText: providerId });
	await expect(circuitRow).toContainText("open");
	await expect(circuitRow).toContainText("1");
	page.once("dialog", (dialog) => dialog.accept());
	await circuitRow.getByRole("button").click();
	await expect(circuitRow).toContainText("closed");
	await expect(circuitRow).toContainText("0");
	expect(resetCount).toBe(1);
});

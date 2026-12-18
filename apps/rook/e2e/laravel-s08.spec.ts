import { expect, test } from "@playwright/test";

test("inspects and invalidates cached responses", async ({ page }) => {
	const signature = "a".repeat(64);
	const csrfToken = ["e2e", "csrf", "fixture"].join("-");
	const stats = {
		hits: 9,
		misses: 3,
		evictions: 1,
		entries: 1,
		max_entries: 10,
	};
	let signatures = [
		{
			signature,
			request_id: "req-cache-s08",
			model: "gpt-4o",
			provider: "openai",
			cached_at: "2026-12-16T09:00:00Z",
			last_accessed: "2026-12-16T09:01:00Z",
			request_metadata: {
				message_count: 1,
				has_tools: false,
				max_tokens: null,
				temperature: null,
			},
		},
	];
	let individualDeletes = 0;
	let fullClears = 0;

	await page.route("**/login", async (route) => {
		await route.fulfill({
			status: 200,
			contentType: "application/json",
			body: JSON.stringify({ csrf_token: csrfToken }),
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
		const { pathname } = new URL(request.url());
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
		if (pathname === "/api/cache/stats" && method === "GET") {
			return json(stats);
		}
		if (pathname === "/api/cache/signatures" && method === "GET") {
			return json(signatures);
		}
		if (pathname === `/api/cache/signature/${signature}` && method === "GET") {
			return json({
				signature,
				content: "synthetic cached response",
			});
		}
		if (pathname === `/api/cache/${signature}` && method === "DELETE") {
			individualDeletes += 1;
			signatures = [];
			stats.entries = 0;
			return route.fulfill({ status: 204 });
		}
		if (pathname === "/api/cache" && method === "DELETE") {
			fullClears += 1;
			signatures = [];
			stats.hits = 0;
			stats.misses = 0;
			stats.entries = 0;
			return route.fulfill({ status: 204 });
		}

		return json({ error: "UNEXPECTED_TEST_REQUEST", pathname, method }, 404);
	});

	await page.goto("cache");
	await expect(page.getByText("75%")).toBeVisible();
	await expect(page.getByText("req-cache-s08")).toBeVisible();

	await page.getByRole("button", { name: "Inspect" }).click();
	await expect(page.locator("pre")).toContainText("synthetic cached response");

	page.once("dialog", (dialog) => dialog.dismiss());
	await page.getByRole("button", { name: "Delete" }).click();
	await expect(page.getByText("req-cache-s08")).toBeVisible();
	expect(individualDeletes).toBe(0);

	page.once("dialog", (dialog) => dialog.accept());
	await page.getByRole("button", { name: "Delete" }).click();
	await expect(page.getByText("req-cache-s08")).toHaveCount(0);
	expect(individualDeletes).toBe(1);

	page.once("dialog", (dialog) => dialog.accept());
	await page.getByTestId("cache-clear").click();
	await expect(page.getByText("No cached signature entries")).toBeVisible();
	expect(fullClears).toBe(1);
});

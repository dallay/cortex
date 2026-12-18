import process from "node:process";
import { expect, test } from "@playwright/test";

test.describe("Laravel dashboard authentication", () => {
	test.use({ storageState: { cookies: [], origins: [] } });

	test("signs in and keeps a protected deep link after refresh", async ({
		page,
	}, testInfo) => {
		const password = process.env.ADMIN_PASSWORD ?? "Admin123!234";
		let loginStatus: number | undefined;
		page.on("response", (response) => {
			if (
				new URL(response.url()).pathname === "/login" &&
				response.request().method() === "POST"
			) {
				loginStatus = response.status();
			}
		});
		await page.goto("/login");
		const passwordInput = page.locator("#login-password");
		await expect(passwordInput).toBeVisible();
		await page.screenshot({ path: testInfo.outputPath("login-before.png") });

		await passwordInput.fill(password);
		await passwordInput.focus();
		await page.keyboard.press("Tab");
		await expect(
			page.getByRole("button", { name: "Show password" }),
		).toBeFocused();
		await page.keyboard.press("Tab");
		const submitButton = page.locator('form button[type="submit"]');
		await expect(submitButton).toBeFocused();
		await page.keyboard.press("Enter");
		await expect.poll(() => loginStatus).toBe(409);
		await expect(page).toHaveURL(/\/dashboard\/$/);

		let providersApiRequested = false;
		page.on("request", (request) => {
			if (new URL(request.url()).pathname === "/api/providers") {
				providersApiRequested = true;
			}
		});
		const providersPageResponse = page.waitForResponse(
			(response) =>
				new URL(response.url()).pathname === "/dashboard/providers" &&
				response.request().headers()["x-inertia"] === "true",
		);
		await page.locator('a[href="/dashboard/providers"]').first().click();
		const response = await providersPageResponse;
		expect(response.status()).toBe(200);
		expect(response.headers()["x-inertia"]).toBe("true");
		await expect(page).toHaveURL(/\/dashboard\/providers$/);
		await expect(
			page.getByRole("heading", { name: "Providers" }).first(),
		).toBeVisible();
		expect(providersApiRequested).toBe(false);

		if ((page.viewportSize()?.width ?? 1280) < 768) {
			await page.getByRole("button", { name: "Toggle Sidebar" }).click();
		}
		let apiKeysApiRequested = false;
		page.on("request", (request) => {
			if (new URL(request.url()).pathname === "/api/api-keys") {
				apiKeysApiRequested = true;
			}
		});
		await page.locator('a[href="/dashboard/api-keys"]').first().click();
		await expect(page).toHaveURL(/\/dashboard\/api-keys$/);
		await expect(
			page.getByRole("heading", { name: "API Keys" }).first(),
		).toBeVisible();
		expect(apiKeysApiRequested).toBe(false);

		if ((page.viewportSize()?.width ?? 1280) < 768) {
			await page.getByRole("button", { name: "Toggle Sidebar" }).click();
		}
		let usageApiRequested = false;
		page.on("request", (request) => {
			if (new URL(request.url()).pathname === "/api/usage") {
				usageApiRequested = true;
			}
		});
		await page.locator('a[href="/dashboard/usage"]').first().click();
		await expect(page).toHaveURL(/\/dashboard\/usage$/);
		await expect(
			page.getByRole("heading", { name: "Usage" }).first(),
		).toBeVisible();
		expect(usageApiRequested).toBe(false);

		await page.goto("settings");
		await expect(page).toHaveURL(/\/dashboard\/settings$/);
		await expect(page.locator("#app")).toBeAttached();
		await page.screenshot({
			path: testInfo.outputPath("protected-before-refresh.png"),
		});

		await page.reload();
		await expect(page).toHaveURL(/\/dashboard\/settings$/);
		await expect(page.locator("#app")).toBeAttached();
		await page.screenshot({
			path: testInfo.outputPath("protected-after-refresh.png"),
		});

		let logoutStatus: number | undefined;
		page.on("response", (response) => {
			if (
				new URL(response.url()).pathname === "/logout" &&
				response.request().method() === "POST"
			) {
				logoutStatus = response.status();
			}
		});
		if ((page.viewportSize()?.width ?? 1280) < 768) {
			await page.getByRole("button", { name: "Toggle Sidebar" }).click();
		}
		await page.getByRole("button", { name: /admin/ }).click();
		await page.getByRole("menuitem", { name: "Sign out" }).click();
		await expect.poll(() => logoutStatus).toBe(409);
		await expect(page).toHaveURL(/\/login$/);
		const meStatus = await page.evaluate(async () => {
			const response = await fetch("/api/me", { credentials: "include" });
			return response.status;
		});
		expect(meStatus).toBe(401);
	});
});

import { expect, test } from "@playwright/test";

test.use({ storageState: { cookies: [], origins: [] } });

test("submitting an empty login form blocks submission and keeps focus on /login", async ({
	page,
}) => {
	const loginRequests: string[] = [];

	await test.step("Open the unauthenticated /login page", async () => {
		await page.context().clearCookies();
		page.on("request", (request) => {
			if (request.method() === "POST" && request.url().includes("/login")) {
				loginRequests.push(request.url());
			}
		});
		await page.goto("login");
		await expect(page.locator("#login-password")).toBeVisible({
			timeout: 10_000,
		});
	});

	await test.step("Attempt to submit the login form with an empty password", async () => {
		await page.locator("#login-password").fill("");
		await page.locator('button[type="submit"]').click();
	});

	await test.step("Verify native constraint validation blocks submission and stays on /login", async () => {
		const isMissingValue = await page
			.locator("#login-password")
			.evaluate((input: HTMLInputElement) => input.validity.valueMissing);
		expect(isMissingValue).toBe(true);
		expect(loginRequests).toEqual([]);
		await expect(page).toHaveURL(/\/login/);
	});
});

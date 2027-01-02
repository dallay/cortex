import { expect, test } from "@playwright/test";

const skipBackend = Boolean(process.env.SKIP_BACKEND);

test.use({ storageState: { cookies: [], origins: [] } });

test("submitting an invalid password shows an accessible error and stays on /login", async ({
	page,
}) => {
	test.skip(
		skipBackend,
		"Invalid password verification requires the live Rook backend.",
	);

	await test.step("Open the unauthenticated /login page", async () => {
		await page.context().clearCookies();
		await page.goto("login");
		await expect(page.locator("#login-password")).toBeVisible({
			timeout: 10_000,
		});
	});

	await test.step("Submit a wrong password", async () => {
		await page.locator("#login-password").fill("definitely-wrong-password-123");
		await page.locator('button[type="submit"]').click();
	});

	await test.step("Verify an accessible error alert appears and the user stays on /login", async () => {
		const errorAlert = page.locator("#login-error");
		await expect(errorAlert).toBeVisible({ timeout: 10_000 });
		await expect(errorAlert).toHaveAttribute("role", "alert");
		await expect(page).toHaveURL(/\/login/);
	});
});

import { expect, test } from "@playwright/test";

test("unknown website routes return HTTP 404 without redirecting to a valid product page", async ({
	page,
}) => {
	let responseStatus: number | undefined;

	await test.step("Navigate to a non-existent website path", async () => {
		const response = await page.goto("this-route-does-not-exist/");
		responseStatus = response?.status();
	});

	await test.step("Verify the server responds with HTTP 404", async () => {
		expect(responseStatus).toBe(404);
		await expect(page).toHaveURL(/this-route-does-not-exist\/$/);
	});
});

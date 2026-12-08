import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";

for (const [path, title] of [
	["./", /Route\.\s*Build\.\s*Recall\./],
	["rook/", /Rook/],
	["huginn/", /Huginn/],
	["muninn/", /Muninn/],
] as const) {
	test(`${path} is accessible and fits the viewport`, async ({ page }) => {
		const response = await page.goto(path);
		expect(response?.ok()).toBe(true);
		await expect(
			page.getByRole("heading", { level: 1, name: title }),
		).toBeVisible();

		const axe = await new AxeBuilder({ page })
			.withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
			.analyze();
		expect(axe.violations).toEqual([]);

		const layout = await page.evaluate(() => ({
			hasOverflow: document.documentElement.scrollWidth > window.innerWidth,
			failedImages: Array.from(document.images).filter(
				(image) => !image.complete || !image.naturalWidth,
			).length,
		}));
		expect(layout).toEqual({ hasOverflow: false, failedImages: 0 });
	});
}

test("keyboard and navigation reach the Rook fallback demo", async ({
	page,
}) => {
	await page.goto("./");
	await page.keyboard.press("Tab");
	await expect(
		page.getByRole("link", { name: "Skip to content" }),
	).toBeFocused();
	await page.keyboard.press("Enter");
	await expect(page.locator("main")).toBeFocused();

	await page.getByRole("link", { name: "Rook", exact: true }).click();
	const toggle = page.getByRole("button", { name: "Primary offline" });
	await toggle.focus();
	await page.keyboard.press("Space");
	await expect(toggle).toHaveAttribute("aria-pressed", "true");
	await expect(page.getByRole("status")).toContainText(
		"Request served by fallback",
	);
	await page.keyboard.press("Space");
	await expect(page.getByRole("status")).toContainText(
		"Request served by primary",
	);
});

import AxeBuilder from "@axe-core/playwright";
import {expect, test} from "@playwright/test";

for (const [path, title] of [
  ["./", /Route\.\s*Build\.\s*Recall\./],
  ["rook/", /Rook/],
  ["huginn/", /Huginn/],
  ["muninn/", /Muninn/],
] as const) {
  test(`${path} is accessible and fits the viewport`, async ({page}) => {
    const response = await page.goto(path);
    expect(response?.ok()).toBe(true);
    await expect(
        page.getByRole("heading", {level: 1, name: title}),
    ).toBeVisible();

    const axe = await new AxeBuilder({page})
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
        .analyze();
    expect(axe.violations).toEqual([]);

    const layout = await page.evaluate(() => ({
      hasOverflow: document.documentElement.scrollWidth > window.innerWidth,
      failedImages: Array.from(document.images).filter(
          (image) => !image.complete || !image.naturalWidth,
      ).length,
    }));
    expect(layout).toEqual({hasOverflow: false, failedImages: 0});
  });
}

test("keyboard and navigation reach the Rook fallback demo", async ({
                                                                      page,
                                                                    }) => {
  await page.goto("./");
  await page.keyboard.press("Tab");
  await expect(
      page.getByRole("link", {name: "Skip to content"}),
  ).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.locator("main")).toBeFocused();

  await page.getByRole("link", {name: "Rook", exact: true}).click();
  const hero = page.getByRole("region", {name: /Rook keeps your app/});
  const replay = hero.getByRole("button", {name: "Replay fallback"});
  await expect(hero.getByRole("status")).toContainText("HTTP 200");
  await expect(hero.getByRole("figure")).toContainText("fallback reply");
  await replay.focus();
  await page.keyboard.press("Space");
  await expect(hero.getByRole("status")).toContainText("HTTP 500");
  await page.keyboard.press("Enter");
  await expect(hero.getByRole("status")).toContainText("Anthropic");
  await page.keyboard.press("Enter");
  await expect(hero.getByRole("status")).toContainText("HTTP 200");
  await expect(replay).toBeFocused();
  await hero.getByRole("link", {name: "See integration example"}).click();
  await expect(page).toHaveURL(/#example$/);
});

test("Rook shows the complete recorded trace without JavaScript", async ({
                                                                           browser,
                                                                           baseURL,
                                                                         }) => {
  const context = await browser.newContext({
    javaScriptEnabled: false,
    baseURL,
  });
  try {
    const page = await context.newPage();
    await page.goto("rook/");
    const hero = page.getByRole("region", {name: /Rook keeps your app/});
    await expect(hero.getByRole("list")).toContainText("HTTP 500");
    await expect(hero.getByRole("figure")).toContainText("fallback reply");
    await expect(hero.getByRole("button")).toHaveCount(0);
  } finally {
    await context.close();
  }
});

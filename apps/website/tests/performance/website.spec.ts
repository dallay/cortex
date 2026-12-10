import {expect, test} from "@playwright/test";

const budgets = {lcpMs: 2_500, layoutShift: 0.1, transferBytes: 96 * 1024};

for (const path of ["./", "rook/", "huginn/", "muninn/"]) {
  test(`${path} stays inside the mobile performance budgets`, async ({
                                                                       page,
                                                                       context,
                                                                     }, testInfo) => {
    const cdp = await context.newCDPSession(page);
    await cdp.send("Network.enable");
    await cdp.send("Network.setCacheDisabled", {cacheDisabled: true});
    await cdp.send("Network.emulateNetworkConditions", {
      offline: false,
      latency: 150,
      downloadThroughput: 200_000,
      uploadThroughput: 93_750,
    });
    await cdp.send("Emulation.setCPUThrottlingRate", {rate: 4});

    const requestedOrigins = new Set<string>();
    page.on("request", (request) => {
      requestedOrigins.add(new URL(request.url()).origin);
    });
    const response = await page.goto(path, {waitUntil: "load"});
    expect(response?.ok()).toBe(true);
    const metrics = await page.evaluate(async () => {
      let lcpMs: number | null = null;
      let layoutShift = 0;
      const paint = new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) lcpMs = entry.startTime;
      });
      paint.observe({type: "largest-contentful-paint", buffered: true});
      const shift = new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) {
          const layout = entry as PerformanceEntry & {
            value: number;
            hadRecentInput: boolean;
          };
          if (!layout.hadRecentInput) layoutShift += layout.value;
        }
      });
      shift.observe({type: "layout-shift", buffered: true});
      await document.fonts.ready;
      await new Promise((resolve) => setTimeout(resolve, 750));
      paint.disconnect();
      shift.disconnect();

      const entries = [
        ...performance.getEntriesByType("navigation"),
        ...performance.getEntriesByType("resource"),
      ] as PerformanceResourceTiming[];
      return {
        lcpMs,
        layoutShift,
        transferBytes: entries.reduce(
            (sum, entry) => sum + entry.transferSize,
            0,
        ),
      };
    });
    await testInfo.attach("mobile lab metrics", {
      body: JSON.stringify({metrics, budgets}, null, 2),
      contentType: "application/json",
    });
    expect(
        [...requestedOrigins],
        "All measured requests must be same-origin",
    ).toEqual([new URL(page.url()).origin]);
    expect(
        metrics.lcpMs,
        "Largest Contentful Paint must be observed",
    ).not.toBeNull();
    expect(metrics.lcpMs).toBeLessThanOrEqual(budgets.lcpMs);
    expect(metrics.layoutShift).toBeLessThanOrEqual(budgets.layoutShift);
    expect(metrics.transferBytes).toBeGreaterThan(0);
    expect(metrics.transferBytes).toBeLessThanOrEqual(budgets.transferBytes);
  });
}

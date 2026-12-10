import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import test from "node:test";

const output = new URL("../dist/", import.meta.url);
const base = (process.env.CORTEX_SITE_BASE ?? "/").replace(/\/$/, "");
const products = [
  ["rook", "Rook", "fallback reply"],
  ["huginn", "Huginn", "Explain this codebase"],
  ["muninn", "Muninn", "Retrieve the rationale"],
];

for (const [slug, name, example] of products) {
  test(`${name} is linked, prerendered, and has an example`, async () => {
    const home = await readFile(new URL("index.html", output), "utf8");
    assert.ok(home.includes(`href="${base}/${slug}/"`));
    const page = await readFile(new URL(`${slug}/index.html`, output), "utf8");
    assert.match(page, new RegExp(`<h1[^>]*>${name}`));
    assert.ok(page.includes(example));
    assert.ok(page.includes(`href="${base}/#products"`));
    assert.ok(
        page.includes(
            `https://github.com/dallay/cortex/blob/main/apps/${slug}/README.md`,
        ),
    );
  });
}

test("all built CSS, image and script paths resolve", async () => {
  for (const route of ["", ...products.map(([slug]) => `${slug}/`)]) {
    const page = await readFile(new URL(`${route}index.html`, output), "utf8");
    for (const [, path] of page.matchAll(
        /(?:src|href)="([^"]+\.(?:css|js|svg))"/g,
    )) {
      if (path.startsWith("http")) {
        continue;
      }
      assert.ok(path.startsWith(`${base}/`), path);
      assert.ok(
          (await readFile(new URL(path.slice(base.length + 1), output))).length
          >
          0,
          path,
      );
    }
  }
});

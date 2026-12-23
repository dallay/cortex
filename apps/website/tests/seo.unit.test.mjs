import assert from "node:assert/strict";
import test from "node:test";

import { GET as getLlms } from "../src/pages/llms.txt.ts";
import { GET as getRobots } from "../src/pages/robots.txt.ts";
import { products } from "../src/products.ts";

const production = new URL("https://dallay.github.io");
const preview = new URL("http://localhost:4321");

for (const { base, site } of [
	{ base: "/cortex/", site: production },
	{ base: "/", site: production },
	{ base: "/cortex/", site: undefined },
	{ base: "/", site: undefined },
]) {
	const publicUrl = (route) =>
		site ? new URL(base + route, site).href : base + route;
	test(`robots.txt honors the base ${base} with${site ? "" : "out"} a site`, async () => {
		const url = new URL(`${base}robots.txt`, preview);
		const response = await getRobots({ site, url });
		assert.equal(response.status, 200);
		assert.equal(
			response.headers.get("content-type"),
			"text/plain; charset=utf-8",
		);
		const sitemap = site ? `Sitemap: ${publicUrl("sitemap-index.xml")}\n` : "";
		assert.equal(
			await response.text(),
			`User-agent: *\nAllow: ${base}\n${sitemap}`,
		);
	});
	test(`llms.txt links to each product at ${base} with${site ? "" : "out"} a site`, async () => {
		const url = new URL(`${base}llms.txt`, preview);
		const response = await getLlms({ site, url });
		assert.equal(response.status, 200);
		assert.equal(
			response.headers.get("content-type"),
			"text/plain; charset=utf-8",
		);
		const body = await response.text();
		assert.match(body, /^# Cortex\n\n> /);
		assert.ok(
			body.includes(
				`- [Cortex](${publicUrl("")}): Overview of the three products.`,
			),
		);
		assert.deepEqual(
			[...body.matchAll(/\]\(([^)]+)\)/g)].map(([, link]) => link),
			[
				publicUrl(""),
				publicUrl("rook/"),
				publicUrl("huginn/"),
				publicUrl("muninn/"),
			],
		);
		for (const product of products) {
			assert.ok(body.includes(`: ${product.description}`));
		}
	});
}

import type { APIRoute } from "astro";
import { sitePath } from "../products.ts";

export const GET: APIRoute = ({ site, url }) => {
	const base = new URL(".", url).pathname;
	const sitemapPath = sitePath("sitemap-index.xml", base);
	const sitemap = site ? `Sitemap: ${new URL(sitemapPath, site).href}\n` : "";
	return new Response(`User-agent: *\nAllow: ${base}\n${sitemap}`, {
		headers: { "Content-Type": "text/plain; charset=utf-8" },
	});
};

import type { APIRoute } from "astro";
import { sitePath } from "../products";

export const GET: APIRoute = ({ site }) => {
	const sitemap = site
		? `Sitemap: ${new URL(sitePath("sitemap-index.xml"), site).href}\n`
		: "";
	return new Response(`User-agent: *\nAllow: ${sitePath()}\n${sitemap}`, {
		headers: { "Content-Type": "text/plain; charset=utf-8" },
	});
};

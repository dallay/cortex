import type { APIRoute } from "astro";
import { products, sitePath } from "../products.ts";

export const GET: APIRoute = ({ site, url }) => {
	const base = new URL(".", url).pathname;
	const publicUrl = (path = "") => {
		const relativePath = sitePath(path, base);
		return site ? new URL(relativePath, site).href : relativePath;
	};
	const links = products.map((product) => {
		const href = publicUrl(`${product.slug}/`);
		return `- [${product.name}](${href}): ${product.description}`;
	});
	const body = [
		"# Cortex",
		"",
		"> Open-source Rust tools for AI workflows: an AI gateway, local coding agent, and persistent agent memory.",
		"",
		"## Products",
		"",
		`- [Cortex](${publicUrl()}): Overview of the three products.`,
		...links,
		"",
	].join("\n");
	return new Response(body, {
		headers: { "Content-Type": "text/plain; charset=utf-8" },
	});
};

import type { APIRoute } from "astro";
import { products, sitePath } from "../products";

export const GET: APIRoute = ({ site }) => {
	const url = (path = "") =>
		site ? new URL(sitePath(path), site).href : sitePath(path);
	const links = products.map(
		(product) =>
			`- [${product.name}](${url(`${product.slug}/`)}): ${product.description}`,
	);
	const body = [
		"# Cortex",
		"",
		"> Open-source Rust tools for AI workflows: an AI gateway, local coding agent, and persistent agent memory.",
		"",
		"## Products",
		"",
		`- [Cortex](${url()}): Overview of the three products.`,
		...links,
		"",
	].join("\n");
	return new Response(body, {
		headers: { "Content-Type": "text/plain; charset=utf-8" },
	});
};

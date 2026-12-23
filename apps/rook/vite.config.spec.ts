// @vitest-environment node

import type { IncomingMessage } from "node:http";
import { describe, expect, it } from "vitest";
import viteConfig from "./vite.config";

const loginProxy = viteConfig.server?.proxy?.["/login"];

if (typeof loginProxy !== "object" || loginProxy === null) {
	throw new Error("The /login Vite proxy must use an options object");
}

describe("Vite /login proxy", () => {
	const bypass = loginProxy.bypass;

	function bypassGet(headers: IncomingMessage["headers"]) {
		return bypass?.({ method: "GET", headers } as IncomingMessage);
	}

	it("proxies Inertia requests and serves the SPA for plain HTML navigation", () => {
		expect(
			bypassGet({
				accept: "text/html, application/xhtml+xml",
				"x-inertia": "true",
			}),
		).toBeUndefined();
		expect(bypassGet({ accept: "text/html" })).toBe(
			`${viteConfig.base}index.html`,
		);
	});
});

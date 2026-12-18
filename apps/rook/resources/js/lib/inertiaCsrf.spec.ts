import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

beforeEach(() => {
	vi.resetModules();
});

afterEach(() => {
	vi.unstubAllGlobals();
});

describe("getInertiaCsrfToken", () => {
	it("fetches the same-origin JSON token and reuses it until refreshed", async () => {
		const fetchMock = vi.fn().mockResolvedValueOnce(
			new Response(JSON.stringify({ csrf_token: "csrf-token-first" }), {
				status: 200,
			}),
		);
		vi.stubGlobal("fetch", fetchMock);
		const { getInertiaCsrfToken } = await import("./inertiaCsrf");

		expect(await getInertiaCsrfToken()).toBe("csrf-token-first");
		expect(await getInertiaCsrfToken()).toBe("csrf-token-first");
		expect(fetchMock).toHaveBeenCalledTimes(1);
		expect(fetchMock).toHaveBeenCalledWith("/login", {
			credentials: "include",
			signal: expect.any(AbortSignal),
		});
	});

	it("fetches a new token after bootstrap rotates the CSRF cookie", async () => {
		const fetchMock = vi
			.fn()
			.mockResolvedValueOnce(
				new Response(JSON.stringify({ csrf_token: "csrf-before" }), {
					status: 200,
				}),
			)
			.mockResolvedValueOnce(
				new Response(JSON.stringify({ csrf_token: "csrf-after" }), {
					status: 200,
				}),
			);
		vi.stubGlobal("fetch", fetchMock);
		const { getInertiaCsrfToken } = await import("./inertiaCsrf");

		expect(await getInertiaCsrfToken()).toBe("csrf-before");
		expect(await getInertiaCsrfToken(true)).toBe("csrf-after");
		expect(fetchMock).toHaveBeenCalledTimes(2);
	});

	it("rejects an invalid or unavailable token response", async () => {
		const fetchMock = vi
			.fn()
			.mockResolvedValueOnce(
				new Response(JSON.stringify({ csrf_token: null }), { status: 200 }),
			);
		vi.stubGlobal("fetch", fetchMock);
		const { getInertiaCsrfToken } = await import("./inertiaCsrf");

		await expect(getInertiaCsrfToken()).rejects.toThrow(
			"Invalid CSRF token response",
		);
	});

	it("uses a token rotated by an Inertia response without fetching again", async () => {
		const fetchMock = vi.fn();
		vi.stubGlobal("fetch", fetchMock);
		const { getInertiaCsrfToken, setInertiaCsrfToken } = await import(
			"./inertiaCsrf"
		);

		setInertiaCsrfToken("csrf-token-rotated");
		expect(await getInertiaCsrfToken()).toBe("csrf-token-rotated");
		expect(fetchMock).not.toHaveBeenCalled();
	});
});

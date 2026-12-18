const CSRF_TOKEN_TIMEOUT_MS = 10_000;

let cachedToken: string | null = null;
let pendingToken: Promise<string> | null = null;

export async function getInertiaCsrfToken(
	forceRefresh = false,
): Promise<string> {
	if (forceRefresh) {
		cachedToken = null;
		pendingToken = null;
	}
	if (cachedToken) return cachedToken;
	if (pendingToken) return pendingToken;

	const request = fetchCsrfToken();
	pendingToken = request;
	try {
		const token = await request;
		if (pendingToken === request) cachedToken = token;
		return token;
	} finally {
		if (pendingToken === request) pendingToken = null;
	}
}

export function setInertiaCsrfToken(token: string): void {
	if (!token) return;
	cachedToken = token;
	pendingToken = null;
}

async function fetchCsrfToken(): Promise<string> {
	const controller = new AbortController();
	const timeout = setTimeout(() => controller.abort(), CSRF_TOKEN_TIMEOUT_MS);
	try {
		const response = await fetch("/login", {
			credentials: "include",
			signal: controller.signal,
		});
		if (!response.ok) {
			throw new Error(`Failed to fetch CSRF token: HTTP ${response.status}`);
		}

		const body: unknown = await response.json();
		if (
			typeof body !== "object" ||
			body === null ||
			!("csrf_token" in body) ||
			typeof body.csrf_token !== "string" ||
			body.csrf_token.length === 0
		) {
			throw new Error("Invalid CSRF token response");
		}
		return body.csrf_token;
	} finally {
		clearTimeout(timeout);
	}
}

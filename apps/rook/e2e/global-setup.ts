import { mkdir } from "node:fs/promises";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { chromium, request } from "@playwright/test";

const __dirname = path.dirname(fileURLToPath(import.meta.url));

// Use 127.0.0.1 for API (Docker proxy on macOS only forwards IPv4)
// Keep the dashboard origin on localhost for both Vite and embedded Laravel.
const API_BASE_URL = process.env.API_BASE_URL || "http://127.0.0.1:8081";
const DASHBOARD_URL = (
	process.env.LARAVEL_DASHBOARD_URL ??
	process.env.DASHBOARD_URL ??
	"http://localhost:4747/dashboard"
).replace(/\/+$/, "");
const ADMIN_PASSWORD = process.env.ADMIN_PASSWORD || "Admin123!234";

export const AUTH_STATE_PATH = path.join(__dirname, ".auth", "admin.json");

async function getCsrfToken(
	api: Awaited<ReturnType<typeof request.newContext>>,
): Promise<{ token: string; cookie: string }> {
	const res = await api.get(`${API_BASE_URL}/login`);
	const body = await res.json();
	const token = body.csrf_token as string;
	const cookie =
		/csrf_token=([^;]+)/.exec(res.headers()["set-cookie"] ?? "")?.[1] ?? token;
	return { token, cookie };
}

async function saveAuthState(): Promise<void> {
	// Launch a real browser so we can capture browser-level cookies (storageState).
	const browser = await chromium.launch();
	const context = await browser.newContext();
	const page = await context.newPage();

	// Obtain CSRF token via the page's request context (shares cookies with the page).
	const csrfRes = await page.request.get(`${API_BASE_URL}/login`, {
		headers: { Host: "localhost" },
	});
	const csrfBody = await csrfRes.json();
	const csrfToken = csrfBody.csrf_token as string;
	const csrfCookie =
		/csrf_token=([^;]+)/.exec(csrfRes.headers()["set-cookie"] ?? "")?.[1] ??
		csrfToken;

	const loginRes = await page.request.post(`${API_BASE_URL}/login`, {
		data: { username: "admin", password: ADMIN_PASSWORD },
		headers: {
			"Content-Type": "application/json",
			Host: "localhost",
			"X-CSRF-Token": csrfToken,
			Cookie: `csrf_token=${csrfCookie}`,
		},
	});

	if (!loginRes.ok()) {
		await browser.close();
		throw new Error(
			`[globalSetup] saveAuthState login failed: ${loginRes.status()} ${await loginRes.text()}`,
		);
	}

	// The auth_token is issued by the backend (port 3773).  The frontend (Vite, port 4747)
	// proxies /api/* to the backend, so the cookie must be registered for the FRONTEND
	// origin — otherwise the browser won't send it with proxied API requests.
	const authToken = /auth_token=([^;]+)/.exec(
		loginRes.headers()["set-cookie"] ?? "",
	)?.[1];
	if (!authToken) {
		await browser.close();
		throw new Error(
			"[globalSetup] Login response did not include auth_token cookie",
		);
	}

	// The POST /login body carries the same csrf_token the backend set in the
	// CSRF cookie. Persist it as HttpOnly in the browser test context so the UI
	// must obtain the token through same-origin GET /login rather than document.cookie.
	const loginBody = (await loginRes.json()) as { csrf_token?: string };
	const csrfTokenFromLogin = loginBody.csrf_token;
	if (!csrfTokenFromLogin) {
		await browser.close();
		throw new Error(
			"[globalSetup] Login response did not include csrf_token in body",
		);
	}

	await context.addCookies([
		{
			name: "auth_token",
			value: authToken,
			// Set domain + path explicitly (NOT `url:`) so the cookie is sent with
			// ALL requests to the frontend origin — including Vite-proxied API
			// calls like /api/me. Using `url: DASHBOARD_URL` would infer path
			// `/dashboard`, blocking cookies from being sent to /api/* routes.
			domain: "localhost",
			path: "/",
			httpOnly: true,
			sameSite: "Lax",
			secure: false,
		},
		{
			name: "csrf_token",
			value: csrfTokenFromLogin,
			domain: "localhost",
			path: "/",
			httpOnly: true,
			sameSite: "Strict",
			secure: false,
		},
	]);

	// Navigate to the app so Vue router and auth store initialise with the cookie.
	await page.goto(`${DASHBOARD_URL}/`);
	await page.waitForLoadState("networkidle");

	// Persist cookies + localStorage for reuse by tests.
	await mkdir(path.dirname(AUTH_STATE_PATH), { recursive: true });
	await context.storageState({ path: AUTH_STATE_PATH });
	await browser.close();

	console.log(`[globalSetup] ✓ Auth state saved to ${AUTH_STATE_PATH}`);
}

async function globalSetup(): Promise<void> {
	const api = await request.newContext({
		extraHTTPHeaders: { Host: "localhost" },
	});

	try {
		const statusRes = await api.get(`${API_BASE_URL}/api/bootstrap/status`);
		if (!statusRes.ok()) {
			throw new Error(
				`Backend unreachable: ${statusRes.status()} — is rook running on ${API_BASE_URL}?`,
			);
		}

		const status = await statusRes.json();

		if (status.is_initialized) {
			// Already initialized — verify we can login with the expected password
			const csrf = await getCsrfToken(api);

			const loginRes = await api.post(`${API_BASE_URL}/login`, {
				data: { username: "admin", password: ADMIN_PASSWORD },
				headers: {
					"Content-Type": "application/json",
					"X-CSRF-Token": csrf.token,
					Cookie: `csrf_token=${csrf.cookie}`,
				},
			});

			if (!loginRes.ok()) {
				throw new Error(
					`[globalSetup] Cannot login with ADMIN_PASSWORD="${ADMIN_PASSWORD}".\n` +
						`The backend DB was initialized with a different password.\n` +
						`Fix: delete ~/.cortex/rook/rook.db, restart rook, then re-run tests.\n` +
						`Or set ADMIN_PASSWORD env var to match your existing admin password.`,
				);
			}

			console.log(
				`[globalSetup] ✓ Backend already initialized, login verified`,
			);
		} else {
			// System is fresh — bootstrap with the test password
			const csrf = await getCsrfToken(api);

			// The bootstrap API no longer returns setup_token in the status response.
			// Obtain it from the environment variable printed at server startup.
			const setupToken = process.env.SETUP_TOKEN;
			if (!setupToken) {
				throw new Error(
					"SETUP_TOKEN env var is required to bootstrap an uninitialized system.\n" +
						"Start rook once to print the token to logs, or set it via the ROOK_SETUP_TOKEN env var.",
				);
			}

			const setupRes = await api.post(`${API_BASE_URL}/api/bootstrap/setup`, {
				data: {
					setup_token: setupToken,
					password: ADMIN_PASSWORD,
				},
				headers: {
					"Content-Type": "application/json",
					"X-CSRF-Token": csrf.token,
					Cookie: `csrf_token=${csrf.cookie}`,
				},
			});

			if (!setupRes.ok()) {
				throw new Error(
					`Bootstrap setup failed: ${setupRes.status()} ${await setupRes.text()}`,
				);
			}

			console.log(`[globalSetup] ✓ Backend bootstrapped with test password`);
		}
	} finally {
		await api.dispose();
	}

	// Save the authenticated browser session for test reuse (avoids per-test logins).
	await saveAuthState();
}

export default globalSetup;

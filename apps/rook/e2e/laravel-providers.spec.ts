import { mkdir } from "node:fs/promises";
import { createServer, type Server } from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "@playwright/test";

const VALID_API_KEY = "synthetic-browser-key-valid";
const INVALID_API_KEY = "synthetic-browser-key-invalid";
const SCREENSHOT_DIR = path.resolve(
	path.dirname(fileURLToPath(import.meta.url)),
	"../../../docs/rook/migration/screenshots/s02",
);

let upstream: Server | undefined;
let upstreamBaseUrl: string;

test.beforeAll(async () => {
	const server = createServer((request, response) => {
		const valid =
			request.method === "GET" &&
			request.url === "/v1/models" &&
			request.headers.authorization === `Bearer ${VALID_API_KEY}`;
		const invalid =
			request.method === "GET" &&
			request.url === "/v1/models" &&
			request.headers.authorization === `Bearer ${INVALID_API_KEY}`;

		response.writeHead(valid ? 200 : invalid ? 401 : 404, {
			"content-type": "application/json",
		});
		response.end(
			JSON.stringify(
				valid
					? { data: [{ id: "gpt-4o-mini", object: "model" }] }
					: { error: { message: "synthetic upstream response" } },
			),
		);
	});
	upstream = server;

	await new Promise<void>((resolve, reject) => {
		server.once("error", reject);
		server.listen(0, "127.0.0.1", resolve);
	});

	const address = server.address();
	if (!address || typeof address === "string") {
		throw new Error("Synthetic provider upstream did not bind");
	}
	upstreamBaseUrl = `http://127.0.0.1:${address.port}/v1`;
});

test.afterAll(async () => {
	if (!upstream?.listening) return;
	const server = upstream;
	await new Promise<void>((resolve, reject) => {
		server.close((error) => (error ? reject(error) : resolve()));
	});
});

test("manages a provider through Laravel without exposing its API key", async ({
	page,
}, testInfo) => {
	await page.goto("providers");
	await expect(page.getByTestId("provider-card-openai")).toBeVisible();
	await page.getByTestId("provider-card-link-openai").click();
	await expect(page).toHaveURL(/\/dashboard\/providers\/openai$/);
	await expect(page.locator('[data-testid^="connection-row-"]')).toHaveCount(0);
	await mkdir(SCREENSHOT_DIR, { recursive: true });
	await page.screenshot({
		path: path.join(SCREENSHOT_DIR, `${testInfo.project.name}-before.png`),
		fullPage: true,
	});

	await page.getByTestId("add-connection").click();
	const dialog = page.getByRole("dialog");
	await expect(dialog).toBeVisible();
	await expect(dialog.getByTestId("provider-form")).not.toHaveAttribute(
		"inert",
	);
	await expect(dialog.getByTestId("kind-select-trigger")).toHaveCount(0);
	await dialog.getByTestId("input-displayName").fill("S02 Browser Provider");
	await dialog.locator("#apiKey").fill(INVALID_API_KEY);
	await dialog.getByTestId("input-baseUrl").fill(upstreamBaseUrl);

	await dialog.getByTestId("test-button").click();
	await expect(dialog.getByTestId("test-result-icon-error")).toBeVisible();

	await dialog.locator("#apiKey").fill(VALID_API_KEY);
	await dialog.getByTestId("test-button").click();
	await expect(dialog.getByTestId("test-result-icon-ok")).toBeVisible();

	const createResponsePromise = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return (
			response.request().method() === "POST" &&
			url.pathname === "/api/providers"
		);
	});
	await dialog.getByTestId("save-button").click();
	const createResponse = await createResponsePromise;
	const createBody = (await createResponse.json()) as {
		id: string;
		providerKind: string;
		credentials: Record<string, never>;
		code?: string;
	};
	expect(
		createResponse.status(),
		`create response code: ${createBody.code ?? "unknown"}`,
	).toBe(201);
	const created = createBody;
	expect(created.providerKind).toBe("openai");
	expect(created.credentials).toEqual({});

	const connectionId = created.id;
	const row = page.getByTestId(`connection-row-${connectionId}`);
	await expect(row).toBeVisible();
	await expect(row).toContainText("S02 Browser Provider");

	const savedTestPromise = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return (
			response.request().method() === "POST" &&
			url.pathname === `/api/providers/${connectionId}/test`
		);
	});
	await page.getByTestId(`connection-test-${connectionId}`).click();
	const savedTest = await savedTestPromise;
	expect(savedTest.status()).toBe(200);
	expect(await savedTest.json()).toMatchObject({ valid: true });
	await expect(row).toContainText("Connected");

	await page.getByTestId(`connection-edit-${connectionId}`).click();
	await expect(dialog).toBeVisible();
	await expect(dialog.getByTestId("provider-form")).not.toHaveAttribute(
		"inert",
	);
	const displayNameInput = dialog.getByTestId("input-displayName");
	await displayNameInput.fill("S02 Edited Browser Provider");
	await expect(displayNameInput).toHaveValue("S02 Edited Browser Provider");
	await dialog.locator("#apiKey").fill(VALID_API_KEY);
	await dialog.getByTestId("switch-enabled").click();
	await expect(dialog.getByTestId("switch-enabled")).toHaveAttribute(
		"aria-checked",
		"false",
	);
	await dialog.getByTestId("test-button").click();
	await expect(dialog.getByTestId("test-result-icon-ok")).toBeVisible();

	const updateResponsePromise = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return (
			response.request().method() === "PUT" &&
			url.pathname === `/api/providers/${connectionId}`
		);
	});
	await dialog.getByTestId("save-button").click();
	const updateResponse = await updateResponsePromise;
	expect(updateResponse.status()).toBe(200);
	const updateRequestBody = updateResponse.request().postDataJSON() as {
		name?: string;
		isActive?: boolean;
	};
	expect(updateRequestBody.name).toBe("S02 Edited Browser Provider");
	expect(updateRequestBody.isActive).toBe(false);
	expect(await updateResponse.json()).toMatchObject({
		name: "S02 Edited Browser Provider",
		isActive: false,
	});
	await expect(dialog).toBeHidden();
	await expect(row).toContainText("S02 Edited Browser Provider");
	await expect(
		page.getByTestId(`connection-toggle-${connectionId}`),
	).toHaveAttribute("aria-checked", "false");

	await page.reload();
	const persistedRow = page.getByTestId(`connection-row-${connectionId}`);
	await expect(persistedRow).toBeVisible();
	await expect(persistedRow).toContainText("S02 Edited Browser Provider");
	await expect(
		page.getByTestId(`connection-toggle-${connectionId}`),
	).toHaveAttribute("aria-checked", "false");
	await page.screenshot({
		path: path.join(SCREENSHOT_DIR, `${testInfo.project.name}-after.png`),
		fullPage: true,
	});

	await page.goto("providers");
	const providerCard = page.getByTestId("provider-card-openai");
	await expect(providerCard).toBeVisible();
	await expect(
		page.getByTestId("provider-card-connections-openai"),
	).toContainText("1 connection");
	await expect(page.getByTestId("provider-card-disabled-openai")).toBeVisible();

	const providerToggle = page.getByTestId("provider-card-toggle-openai");
	await expect(providerToggle).toHaveAttribute("aria-checked", "false");
	const enableResponsePromise = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return (
			response.request().method() === "PUT" &&
			url.pathname === "/api/providers/kind/openai/active"
		);
	});
	await providerToggle.click();
	const enableResponse = await enableResponsePromise;
	expect(enableResponse.status()).toBe(200);
	await expect(providerToggle).toHaveAttribute("aria-checked", "true");

	const disableResponsePromise = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return (
			response.request().method() === "PUT" &&
			url.pathname === "/api/providers/kind/openai/active"
		);
	});
	await providerToggle.click();
	const disableResponse = await disableResponsePromise;
	expect(disableResponse.status()).toBe(200);
	await expect(providerToggle).toHaveAttribute("aria-checked", "false");
	await expect(page.getByTestId("provider-card-disabled-openai")).toBeVisible();
	await page.screenshot({
		path: path.join(
			SCREENSHOT_DIR,
			`${testInfo.project.name}-catalog-after.png`,
		),
		fullPage: true,
	});

	const csrfCookie = (await page.context().cookies()).find(
		(cookie) => cookie.name === "csrf_token",
	);
	if (!csrfCookie)
		throw new Error("CSRF cookie is missing from the test session");
	const providerUrl = new URL(`/api/providers/${connectionId}`, page.url());
	const deleteResponse = await page.request.delete(providerUrl.toString(), {
		headers: { "x-csrf-token": csrfCookie.value },
	});
	expect(deleteResponse.status()).toBe(204);
	const providerList = await page.request.get(
		new URL("/api/providers", page.url()).toString(),
	);
	expect(await providerList.json()).toEqual([]);
});

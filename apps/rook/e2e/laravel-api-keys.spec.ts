import { expect, test } from "@playwright/test";

test("manages API key scopes, rotation, and revocation through Laravel", async ({
	page,
}) => {
	const label = `S03 browser key ${Date.now()}`;
	const updatedLabel = `${label} updated`;
	await page.goto("api-keys");

	await page.getByRole("button", { name: "Create API Key" }).click();
	const createDialog = page.getByRole("dialog");
	await createDialog.getByTestId("input-api-key-label").fill(label);
	await createDialog.getByTestId("scope-checkbox-chat-write").click();
	await createDialog.getByTestId("api-key-tier").selectOption("free");

	const createResponsePromise = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return (
			response.request().method() === "POST" && url.pathname === "/api/api-keys"
		);
	});
	await createDialog.getByRole("button", { name: "Create Key" }).click();
	const createResponse = await createResponsePromise;
	expect(createResponse.status()).toBe(201);
	const created = (await createResponse.json()) as {
		key: { id: string; scopes: string[]; tier: string };
		plaintextKey: string;
	};
	expect(created.key.scopes).toContain("chat:read");
	expect(created.key.scopes).not.toContain("chat:write");
	expect(created.key.tier).toBe("free");
	const originalKey = created.plaintextKey;
	await expect(page.getByTestId("api-key-display")).toHaveText(originalKey);
	await expect(page.getByText(/shown once/i)).toBeVisible();
	await createDialog.getByRole("button", { name: "Done" }).click();

	const row = page.getByRole("row").filter({ hasText: label });
	await expect(row).toBeVisible();
	await expect(row).toContainText("free");
	await expect(row).not.toContainText(originalKey);
	const listResponse = await page.request.get(
		new URL("/api/api-keys", page.url()).toString(),
	);
	expect(listResponse.ok()).toBeTruthy();
	const listed = (await listResponse.json()) as {
		keys: Array<Record<string, unknown>>;
	};
	const listedKey = listed.keys.find((key) => key.id === created.key.id);
	expect(listedKey).toBeDefined();
	expect(listedKey).not.toHaveProperty("plaintextKey");
	expect(listedKey).not.toHaveProperty("keyHash");

	await row.getByRole("button").nth(0).click();
	const editDialog = page.getByRole("dialog");
	await expect(
		editDialog.getByRole("heading", { name: "Edit API Key" }),
	).toBeVisible();
	await editDialog.getByTestId("input-api-key-label").fill(updatedLabel);
	const updateResponsePromise = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return (
			response.request().method() === "PUT" &&
			url.pathname === `/api/api-keys/${created.key.id}`
		);
	});
	await editDialog.getByRole("button", { name: "Save Changes" }).click();
	const updateResponse = await updateResponsePromise;
	expect(updateResponse.status()).toBe(200);
	const updatedRow = page.getByRole("row").filter({ hasText: updatedLabel });
	await expect(updatedRow).toBeVisible();

	await updatedRow.getByRole("button").nth(1).click();
	const rotateDialog = page.getByRole("dialog");
	await expect(
		rotateDialog.getByRole("heading", { name: "Rotate API Key" }),
	).toBeVisible();
	const rotateResponsePromise = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return (
			response.request().method() === "POST" &&
			url.pathname === `/api/api-keys/${created.key.id}/rotate`
		);
	});
	await rotateDialog.getByRole("button", { name: "Rotate Key" }).click();
	const rotateResponse = await rotateResponsePromise;
	expect(rotateResponse.status()).toBe(200);
	const rotated = (await rotateResponse.json()) as { plaintextKey: string };
	expect(rotated.plaintextKey).not.toBe(originalKey);
	await expect(page.getByTestId("api-key-display")).toHaveText(
		rotated.plaintextKey,
	);
	await rotateDialog.getByRole("button", { name: "Done" }).click();

	await updatedRow.getByRole("button").nth(2).click();
	const revokeDialog = page.getByRole("dialog");
	const revokeResponsePromise = page.waitForResponse((response) => {
		const url = new URL(response.url());
		return (
			response.request().method() === "DELETE" &&
			url.pathname === `/api/api-keys/${created.key.id}`
		);
	});
	await revokeDialog.getByRole("button", { name: "Revoke Key" }).click();
	const revokeResponse = await revokeResponsePromise;
	expect(revokeResponse.status()).toBe(204);
	await expect(updatedRow).toContainText(/revoked/i);
});

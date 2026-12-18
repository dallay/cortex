import { mount } from "@vue/test-utils";
import { describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import CodexAccountListItem from "@/components/CodexAccountListItem.vue";
import type { CodexAccountResponse } from "@/lib/api";
import en from "@/locales/en.json";

function mountItem(
	account: CodexAccountResponse,
	index = 1,
	canReauthenticate = false,
) {
	return mount(CodexAccountListItem, {
		props: { account, index, canReauthenticate },
		global: {
			plugins: [createI18n({ legacy: false, locale: "en", messages: { en } })],
		},
	});
}

describe("CodexAccountListItem", () => {
	it("renders rich account metadata including email, name, plan, index, and status", () => {
		const futureExp = Math.floor(Date.now() / 1000) + 3600;
		const wrapper = mountItem(
			{
				id: "f8932217-bf93-4452-94f8-d6a51d224b38",
				email: "ada@example.com",
				name: "Ada Lovelace",
				planType: "plus",
				accountId: "acct-999",
				linkedAt: 1_700_000_000,
				expiresAt: futureExp,
			},
			2,
		);

		expect(wrapper.text()).toContain("ada@example.com");
		expect(wrapper.text()).toContain("Ada Lovelace");
		expect(wrapper.text()).toContain("Connected");
		expect(
			wrapper
				.get('[data-testid="codex-plan-f8932217-bf93-4452-94f8-d6a51d224b38"]')
				.text(),
		).toBe("plus");
		expect(wrapper.text()).toContain("#2");
		expect(wrapper.text()).toContain("acct-999");
	});

	it("falls back to local account ID and marks expired tokens", () => {
		const pastExp = Math.floor(Date.now() / 1000) - 60;
		const wrapper = mountItem({
			id: "legacy-id",
			expiresAt: pastExp,
		});

		expect(wrapper.text()).toContain("Account legacy-id");
		expect(wrapper.text()).toContain("Token expired");
	});

	it("emits disconnect and copies full account ID to clipboard", async () => {
		const writeText = vi.fn().mockResolvedValue(undefined);
		Object.defineProperty(navigator, "clipboard", {
			value: { writeText },
			configurable: true,
		});
		const wrapper = mountItem({
			id: "f8932217-bf93-4452-94f8-d6a51d224b38",
			email: "ada@example.com",
		});

		await wrapper
			.get('[data-testid="codex-copy-id-f8932217-bf93-4452-94f8-d6a51d224b38"]')
			.trigger("click");
		expect(writeText).toHaveBeenCalledWith(
			"f8932217-bf93-4452-94f8-d6a51d224b38",
		);

		await wrapper
			.get(
				'[data-testid="codex-disconnect-f8932217-bf93-4452-94f8-d6a51d224b38"]',
			)
			.trigger("click");
		expect(wrapper.emitted("disconnect")).toEqual([
			["f8932217-bf93-4452-94f8-d6a51d224b38"],
		]);
	});

	it("emits reauthentication for the selected account", async () => {
		const wrapper = mountItem(
			{
				id: "f8932217-bf93-4452-94f8-d6a51d224b38",
				email: "ada@example.com",
			},
			1,
			true,
		);

		await wrapper
			.get('[data-testid="codex-reauth-f8932217-bf93-4452-94f8-d6a51d224b38"]')
			.trigger("click");

		expect(wrapper.emitted("reauthenticate")).toEqual([
			["f8932217-bf93-4452-94f8-d6a51d224b38"],
		]);
	});
});

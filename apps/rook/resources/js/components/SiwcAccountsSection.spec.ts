import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import SiwcAccountsSection from "@/components/SiwcAccountsSection.vue";
import en from "@/locales/en.json";
import es from "@/locales/es.json";

const api = vi.hoisted(() => ({
	getSiwcAccounts: vi.fn(),
	setSiwcAccountDisabled: vi.fn(),
	discoverSiwcModels: vi.fn(),
	disconnectSiwcAccount: vi.fn(),
}));
vi.mock("@/lib/api", () => ({ useApi: () => api }));

const ID = "0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5e01";

function account(state: string) {
	return {
		id: ID,
		providerId: `chatgpt-siwc:${ID}`,
		label: "Personal",
		state,
		models: [{ slug: "model-a" }],
	};
}

function snapshot(state = "ready", accounts = [account("ready")]) {
	return {
		state,
		hostId: "urn:uuid:11111111-2222-4333-8444-555555555555",
		accounts,
		usageSettingsUrl: "https://chatgpt.com/#settings/Usage",
	};
}

function mountSection() {
	return mount(SiwcAccountsSection, {
		global: {
			plugins: [createI18n({ legacy: false, locale: "en", messages: { en } })],
			stubs: {
				AlertDialog: {
					props: ["open"],
					template: '<div v-if="open"><slot /></div>',
				},
				AlertDialogContent: { template: "<div><slot /></div>" },
				AlertDialogHeader: { template: "<div><slot /></div>" },
				AlertDialogTitle: { template: "<h2><slot /></h2>" },
				AlertDialogDescription: { template: "<p><slot /></p>" },
				AlertDialogFooter: { template: "<div><slot /></div>" },
				AlertDialogAction: {
					emits: ["click"],
					template:
						"<button @click=\"$emit('click', $event)\"><slot /></button>",
				},
				AlertDialogCancel: { template: "<button><slot /></button>" },
			},
		},
	});
}

afterEach(() => vi.resetAllMocks());

describe("SiwcAccountsSection", () => {
	it("stays discoverable with an actionable setup prerequisite when not configured", async () => {
		api.getSiwcAccounts.mockResolvedValueOnce(snapshot("not_configured", []));
		const wrapper = mountSection();
		await flushPromises();
		const section = wrapper.get('[data-testid="siwc-accounts-section"]');
		expect(section.text()).toContain(en.providers.siwc.title);
		const setup = wrapper.get('[data-testid="siwc-setup-required"]');
		expect(setup.text()).toContain("[server.siwc]");
		expect(setup.text()).toContain("state_dir");
		// No fake ready state, sign-in instructions, actions or credential fields.
		expect(section.text()).not.toContain(en.providers.siwc.state.ready);
		expect(wrapper.find("input").exists()).toBe(false);
		expect(wrapper.find("button").exists()).toBe(false);
		expect(section.text()).not.toContain("rook auth siwc transfer");
	});

	it("shows CLI-only sign-in instructions and the usage link when empty", async () => {
		api.getSiwcAccounts.mockResolvedValueOnce(
			snapshot("authorization_required", []),
		);
		const wrapper = mountSection();
		await flushPromises();
		const text = wrapper.text();
		expect(text).toContain("Continue with ChatGPT");
		expect(text).toContain("rook auth siwc login");
		expect(text).toContain("rook auth siwc transfer");
		// No browser sign-in is offered on the runtime.
		expect(wrapper.find("button[data-testid='siwc-start']").exists()).toBe(
			false,
		);
		const link = wrapper.get('[data-testid="siwc-usage-link"]');
		expect(link.attributes("href")).toBe("https://chatgpt.com/#settings/Usage");
		expect(link.attributes("rel")).toContain("noopener");
		expect(text.toLowerCase()).not.toContain("host-specific revocation");
	});

	it.each([
		["en", en],
		["es", es],
	])(
		"tells the administrator (%s) to configure SIWC and its encryption locally before the CLI login",
		async (locale, messages) => {
			api.getSiwcAccounts.mockResolvedValueOnce(
				snapshot("authorization_required", []),
			);
			const wrapper = mount(SiwcAccountsSection, {
				global: {
					plugins: [
						createI18n({
							legacy: false,
							locale,
							messages: { [locale]: messages },
						}),
					],
				},
			});
			await flushPromises();
			const text = wrapper.text();
			const login = text.indexOf("rook auth siwc login");
			expect(login).toBeGreaterThan(-1);
			// The local prerequisites come before the login command.
			for (const prerequisite of [
				"[server.siwc]",
				"ROOK_SIWC_ENCRYPTION_PASSPHRASE",
				"ROOK_SIWC_ENCRYPTION_SALT",
			]) {
				const at = text.indexOf(prerequisite);
				expect(at, prerequisite).toBeGreaterThan(-1);
				expect(at, prerequisite).toBeLessThan(login);
			}
		},
	);

	it("lists registrations with states, exclusive key guidance and no secrets", async () => {
		api.getSiwcAccounts.mockResolvedValueOnce(
			snapshot("ready", [account("ready")]),
		);
		const wrapper = mountSection();
		await flushPromises();
		const row = wrapper.get(`[data-testid="siwc-account-${ID}"]`);
		expect(row.text()).toContain("Personal");
		expect(row.text()).toContain("model-a");
		expect(row.text()).toContain(`chatgpt-siwc:${ID}`);
		expect(row.text()).toContain(en.providers.siwc.state.ready);
		expect(wrapper.text()).toContain(en.providers.siwc.pinGuidance);
		expect(wrapper.html()).not.toMatch(/token|refresh_token|access_token/i);
	});

	it("disables, enables and rediscovers through the API, then refreshes", async () => {
		api.getSiwcAccounts
			.mockResolvedValueOnce(snapshot())
			.mockResolvedValueOnce(snapshot("ready", [account("disabled")]))
			.mockResolvedValueOnce(snapshot())
			.mockResolvedValueOnce(snapshot());
		api.setSiwcAccountDisabled.mockResolvedValue(undefined);
		api.discoverSiwcModels.mockResolvedValue({ models: [] });
		const wrapper = mountSection();
		await flushPromises();

		await wrapper.get(`[data-testid="siwc-toggle-${ID}"]`).trigger("click");
		await flushPromises();
		expect(api.setSiwcAccountDisabled).toHaveBeenLastCalledWith(ID, true);
		expect(wrapper.get(`[data-testid="siwc-account-${ID}"]`).text()).toContain(
			en.providers.siwc.state.disabled,
		);

		await wrapper.get(`[data-testid="siwc-toggle-${ID}"]`).trigger("click");
		await flushPromises();
		expect(api.setSiwcAccountDisabled).toHaveBeenLastCalledWith(ID, false);

		await wrapper.get(`[data-testid="siwc-discover-${ID}"]`).trigger("click");
		await flushPromises();
		expect(api.discoverSiwcModels).toHaveBeenCalledWith(ID);
		expect(api.getSiwcAccounts).toHaveBeenCalledTimes(4);
	});

	it.each([
		["disconnected", "disconnected"],
		["revocation_unconfirmed", "revocationUnconfirmed"],
	])("reports the %s disconnect outcome honestly", async (outcome, key) => {
		api.getSiwcAccounts
			.mockResolvedValueOnce(snapshot())
			.mockResolvedValueOnce(snapshot("authorization_required", []));
		api.disconnectSiwcAccount.mockResolvedValueOnce({ outcome });
		const wrapper = mountSection();
		await flushPromises();

		await wrapper.get(`[data-testid="siwc-disconnect-${ID}"]`).trigger("click");
		const dialog = wrapper.text();
		expect(dialog).toContain(en.providers.siwc.disconnectDescription);
		expect(dialog.toLowerCase()).not.toContain("host-specific revocation");
		await wrapper
			.get('[data-testid="siwc-disconnect-confirm"]')
			.trigger("click");
		await flushPromises();

		expect(api.disconnectSiwcAccount).toHaveBeenCalledWith(ID);
		const status = wrapper.get('[data-testid="siwc-outcome"]');
		expect(status.attributes("role")).toBe("status");
		expect(status.text()).toBe(
			en.providers.siwc.outcome[
				key as "disconnected" | "revocationUnconfirmed"
			],
		);
	});

	it("disconnects through the real confirmation dialog, which closes itself on click", async () => {
		// Regression: the real AlertDialogAction closes the dialog as part of the
		// click. Stubs hid that the close cleared the pending account first, so
		// the DELETE was never sent in a browser.
		api.getSiwcAccounts
			.mockResolvedValueOnce(snapshot())
			.mockResolvedValueOnce(snapshot("authorization_required", []));
		api.disconnectSiwcAccount.mockResolvedValueOnce({
			outcome: "revocation_unconfirmed",
		});
		const wrapper = mount(SiwcAccountsSection, {
			attachTo: document.body,
			global: {
				plugins: [
					createI18n({ legacy: false, locale: "en", messages: { en } }),
				],
			},
		});
		try {
			await flushPromises();
			await wrapper
				.get(`[data-testid="siwc-disconnect-${ID}"]`)
				.trigger("click");
			await flushPromises();
			const confirm = document.querySelector<HTMLButtonElement>(
				'[data-testid="siwc-disconnect-confirm"]',
			);
			expect(confirm).not.toBeNull();
			confirm?.click();
			await flushPromises();

			expect(api.disconnectSiwcAccount).toHaveBeenCalledExactlyOnceWith(ID);
			expect(wrapper.get('[data-testid="siwc-outcome"]').text()).toBe(
				en.providers.siwc.outcome.revocationUnconfirmed,
			);
			expect(
				document.querySelector('[data-testid="siwc-disconnect-confirm"]'),
			).toBeNull();
		} finally {
			wrapper.unmount();
		}
	});

	it("cancelling the real dialog never disconnects", async () => {
		api.getSiwcAccounts.mockResolvedValue(snapshot());
		const wrapper = mount(SiwcAccountsSection, {
			attachTo: document.body,
			global: {
				plugins: [
					createI18n({ legacy: false, locale: "en", messages: { en } }),
				],
			},
		});
		try {
			await flushPromises();
			await wrapper
				.get(`[data-testid="siwc-disconnect-${ID}"]`)
				.trigger("click");
			await flushPromises();
			const cancel = [...document.querySelectorAll("button")].find(
				(button) => button.textContent?.trim() === en.common.cancel,
			);
			expect(cancel).toBeDefined();
			cancel?.click();
			await flushPromises();
			expect(api.disconnectSiwcAccount).not.toHaveBeenCalled();
			expect(
				document.querySelector('[data-testid="siwc-disconnect-confirm"]'),
			).toBeNull();
		} finally {
			wrapper.unmount();
		}
	});

	function deferred<T>() {
		let resolve!: (value: T) => void;
		const promise = new Promise<T>((r) => {
			resolve = r;
		});
		return { promise, resolve };
	}

	async function confirmDisconnect(wrapper: ReturnType<typeof mountSection>) {
		await wrapper.get(`[data-testid="siwc-disconnect-${ID}"]`).trigger("click");
		await wrapper
			.get('[data-testid="siwc-disconnect-confirm"]')
			.trigger("click");
		await flushPromises();
	}

	it("shows the disconnect outcome and removes the row without waiting for the list refresh", async () => {
		const later = deferred<ReturnType<typeof snapshot>>();
		api.getSiwcAccounts
			.mockResolvedValueOnce(snapshot())
			.mockReturnValueOnce(later.promise);
		api.disconnectSiwcAccount.mockResolvedValueOnce({
			outcome: "revocation_unconfirmed",
		});
		const wrapper = mountSection();
		await flushPromises();

		await confirmDisconnect(wrapper);

		// The refresh GET is still pending: the outcome is already visible.
		expect(api.getSiwcAccounts).toHaveBeenCalledTimes(2);
		expect(wrapper.get('[data-testid="siwc-outcome"]').text()).toBe(
			en.providers.siwc.outcome.revocationUnconfirmed,
		);
		expect(wrapper.find(`[data-testid="siwc-account-${ID}"]`).exists()).toBe(
			false,
		);

		// The later list refresh keeps the outcome.
		later.resolve(snapshot("authorization_required", []));
		await flushPromises();
		expect(wrapper.get('[data-testid="siwc-outcome"]').text()).toBe(
			en.providers.siwc.outcome.revocationUnconfirmed,
		);
		expect(wrapper.find(`[data-testid="siwc-account-${ID}"]`).exists()).toBe(
			false,
		);
	});

	it("shows a failed disconnect distinctly and keeps the row, without waiting for the list refresh", async () => {
		api.getSiwcAccounts
			.mockResolvedValueOnce(snapshot())
			.mockReturnValueOnce(deferred().promise);
		api.disconnectSiwcAccount.mockRejectedValueOnce(new Error("forbidden"));
		const wrapper = mountSection();
		await flushPromises();

		await confirmDisconnect(wrapper);

		expect(wrapper.find('[data-testid="siwc-outcome"]').exists()).toBe(false);
		expect(wrapper.text()).toContain(en.providers.siwc.disconnectFailed);
		expect(wrapper.text()).not.toContain(en.providers.siwc.error);
		expect(wrapper.find(`[data-testid="siwc-account-${ID}"]`).exists()).toBe(
			true,
		);
	});

	it("does not claim disconnection failed when the request times out and refresh confirms the row is gone", async () => {
		api.getSiwcAccounts
			.mockResolvedValueOnce(snapshot())
			.mockResolvedValueOnce(snapshot("ready", []));
		api.disconnectSiwcAccount.mockRejectedValueOnce(
			new Error("request deadline"),
		);
		const wrapper = mountSection();
		await flushPromises();
		await confirmDisconnect(wrapper);
		await flushPromises();
		expect(wrapper.text()).toContain("Could not confirm disconnection");
		expect(wrapper.text()).not.toContain("was not disconnected");
		expect(wrapper.find('[data-testid="siwc-outcome"]').exists()).toBe(false);
		expect(wrapper.find(`[data-testid="siwc-account-${ID}"]`).exists()).toBe(
			false,
		);
	});

	it("ignores a list response requested before the disconnect, so the row is not resurrected", async () => {
		const stale = deferred<ReturnType<typeof snapshot>>();
		const fresh = deferred<ReturnType<typeof snapshot>>();
		api.getSiwcAccounts
			.mockResolvedValueOnce(snapshot())
			.mockReturnValueOnce(stale.promise)
			.mockReturnValueOnce(fresh.promise);
		api.disconnectSiwcAccount.mockResolvedValueOnce({
			outcome: "disconnected",
		});
		const wrapper = mountSection();
		await flushPromises();

		// A refresh is in flight when the administrator disconnects.
		void (wrapper.vm as unknown as { refresh: () => Promise<void> }).refresh();
		await confirmDisconnect(wrapper);

		stale.resolve(snapshot());
		await flushPromises();
		expect(wrapper.find(`[data-testid="siwc-account-${ID}"]`).exists()).toBe(
			false,
		);
		expect(wrapper.get('[data-testid="siwc-outcome"]').text()).toBe(
			en.providers.siwc.outcome.disconnected,
		);

		fresh.resolve(snapshot("authorization_required", []));
		await flushPromises();
		expect(wrapper.find(`[data-testid="siwc-account-${ID}"]`).exists()).toBe(
			false,
		);
	});

	it("shows a retryable error when loading fails and keeps the last state on action failure", async () => {
		api.getSiwcAccounts
			.mockRejectedValueOnce(new Error("offline"))
			.mockResolvedValueOnce(snapshot())
			.mockResolvedValueOnce(snapshot());
		api.setSiwcAccountDisabled.mockRejectedValueOnce(new Error("forbidden"));
		const wrapper = mountSection();
		await flushPromises();
		expect(wrapper.text()).toContain(en.providers.siwc.error);

		await wrapper
			.get("[data-testid='error-banner-retry'], button")
			.trigger("click");
		await flushPromises();
		expect(wrapper.find(`[data-testid="siwc-account-${ID}"]`).exists()).toBe(
			true,
		);

		await wrapper.get(`[data-testid="siwc-toggle-${ID}"]`).trigger("click");
		await flushPromises();
		expect(wrapper.text()).toContain(en.providers.siwc.error);
		expect(wrapper.find(`[data-testid="siwc-account-${ID}"]`).exists()).toBe(
			true,
		);
	});

	it("has Spanish translations for every key", () => {
		const keys = (value: object, prefix = ""): string[] =>
			Object.entries(value).flatMap(([k, v]) =>
				typeof v === "object" ? keys(v, `${prefix}${k}.`) : [`${prefix}${k}`],
			);
		expect(keys(es.providers.siwc).sort()).toEqual(
			keys(en.providers.siwc).sort(),
		);
	});
});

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

	it("offers a compact Connect ChatGPT action and the usage link when empty, without raw manual steps", async () => {
		api.getSiwcAccounts.mockResolvedValueOnce(
			snapshot("authorization_required", []),
		);
		const wrapper = mountSection();
		await flushPromises();
		const text = wrapper.text();
		const open = wrapper.get('[data-testid="siwc-connect-open"]');
		expect(open.text()).toBe(en.providers.siwc.connect.open);
		// No browser sign-in on the runtime and no manual variables in the
		// normal configured path.
		expect(wrapper.find("button[data-testid='siwc-start']").exists()).toBe(
			false,
		);
		for (const manual of [
			"rook auth siwc login",
			"rook auth siwc transfer",
			"ROOK_SIWC_ENCRYPTION_PASSPHRASE",
			"ROOK_SIWC_ENCRYPTION_SALT",
		]) {
			expect(text).not.toContain(manual);
		}
		const link = wrapper.get('[data-testid="siwc-usage-link"]');
		expect(link.attributes("href")).toBe("https://chatgpt.com/#settings/Usage");
		expect(link.attributes("rel")).toContain("noopener");
		expect(text.toLowerCase()).not.toContain("host-specific revocation");
	});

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

	describe("guided Connect ChatGPT dialog", () => {
		const HOST_ID = "urn:uuid:11111111-2222-4333-8444-555555555555";
		const mounted: Array<{ unmount: () => void }> = [];

		afterEach(() => {
			for (const wrapper of mounted.splice(0)) wrapper.unmount();
			Reflect.deleteProperty(navigator, "clipboard");
		});

		async function openDialog(
			locale: "en" | "es" = "en",
			messages: typeof en = en,
		) {
			const wrapper = mount(SiwcAccountsSection, {
				attachTo: document.body,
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
			mounted.push(wrapper);
			await flushPromises();
			await wrapper.get('[data-testid="siwc-connect-open"]').trigger("click");
			await flushPromises();
			return wrapper;
		}

		const find = <T extends Element = HTMLElement>(id: string) =>
			document.querySelector<T>(`[data-testid="${id}"]`);

		async function typeTarget(value: string) {
			const input = find<HTMLInputElement>("siwc-connect-target");
			expect(input).not.toBeNull();
			if (!input) return;
			input.value = value;
			input.dispatchEvent(new Event("input"));
			await flushPromises();
		}

		it.each([
			["en", en],
			["es", es],
		] as const)(
			"generates one bound local command and explains the browser boundary (%s)",
			async (locale, messages) => {
				api.getSiwcAccounts.mockResolvedValue(
					snapshot("authorization_required", []),
				);
				await openDialog(locale, messages);
				const dialog = document.querySelector('[role="dialog"]');
				expect(dialog?.textContent).toContain(
					messages.providers.siwc.connect.title,
				);
				expect(find("siwc-connect-host-id")?.textContent).toBe(HOST_ID);
				// No command before a valid destination.
				expect(find("siwc-connect-command")).toBeNull();

				await typeTarget("admin@rook-vm");
				expect(find("siwc-connect-command")?.textContent).toBe(
					`rook auth siwc connect --to admin@rook-vm --expect-host-id ${HOST_ID}`,
				);
				const text = dialog?.textContent ?? "";
				expect(text).toContain("Continue with ChatGPT");
				expect(text).not.toContain("ROOK_SIWC_ENCRYPTION");
				expect(text.toLowerCase()).not.toContain("host-specific");
			},
		);

		it.each([
			"host;rm -rf /",
			"-oProxyCommand=sh",
			"$(id)@host",
			"user@host:22",
			"a b",
			"admin@rook-vm'",
		])("denies the malformed destination %j", async (bad) => {
			api.getSiwcAccounts.mockResolvedValue(
				snapshot("authorization_required", []),
			);
			await openDialog();
			await typeTarget(bad);
			const input = find<HTMLInputElement>("siwc-connect-target");
			expect(input?.getAttribute("aria-invalid")).toBe("true");
			const error = find("siwc-connect-target-error");
			expect(error?.textContent).toBe(en.providers.siwc.connect.targetInvalid);
			expect(input?.getAttribute("aria-describedby")).toContain(
				error?.id ?? "missing",
			);
			expect(find("siwc-connect-command")).toBeNull();
			expect(find("siwc-connect-copy")).toBeNull();
		});

		it.each([
			undefined,
			"urn:uuid:NOT-A-HOST",
			"urn:uuid:11111111-2222-4333-8444-555555555555; id",
		])("never generates an unbound command for host ID %j", async (hostId) => {
			api.getSiwcAccounts.mockResolvedValue({
				...snapshot("authorization_required", []),
				hostId,
			});
			await openDialog();
			expect(find("siwc-connect-host-missing")?.textContent).toBe(
				en.providers.siwc.connect.hostMissing,
			);
			expect(find("siwc-connect-target")).toBeNull();
			expect(find("siwc-connect-command")).toBeNull();
		});

		it("directs missing host recovery to Check status in both locales and can recover", async () => {
			api.getSiwcAccounts
				.mockResolvedValueOnce({
					...snapshot("authorization_required", []),
					hostId: undefined,
				})
				.mockResolvedValueOnce(snapshot("authorization_required", []));
			await openDialog();
			for (const messages of [en, es])
				expect(messages.providers.siwc.connect.hostMissing).toContain(
					messages.providers.siwc.connect.check,
				);
			find<HTMLButtonElement>("siwc-connect-check")?.click();
			await flushPromises();
			expect(find("siwc-connect-host-id")?.textContent).toBe(HOST_ID);
		});

		it.each([
			["destination", false],
			["destination", true],
			["session", false],
			["session", true],
		] as const)(
			"does not apply pending clipboard feedback to a different %s (failure=%s)",
			async (kind, failure) => {
				api.getSiwcAccounts.mockResolvedValue(
					snapshot("authorization_required", []),
				);
				let finish!: () => void;
				Object.defineProperty(navigator, "clipboard", {
					configurable: true,
					value: {
						writeText: vi.fn(
							() =>
								new Promise<void>((resolve, reject) => {
									finish = () =>
										failure ? reject(new Error("denied")) : resolve();
								}),
						),
					},
				});
				const wrapper = await openDialog();
				await typeTarget("admin@rook-vm");
				find<HTMLButtonElement>("siwc-connect-copy")?.click();
				if (kind === "session") {
					const close = Array.from(
						document.querySelectorAll<HTMLButtonElement>(
							'[role="dialog"] button',
						),
					).find(
						(el) => el.textContent?.trim() === en.providers.siwc.connect.close,
					);
					close?.click();
					await flushPromises();
					await wrapper
						.get('[data-testid="siwc-connect-open"]')
						.trigger("click");
					await flushPromises();
					await typeTarget("admin@rook-vm");
				} else await typeTarget("admin@other-vm");
				finish();
				await flushPromises();
				expect(find("siwc-connect-copy-status")).toBeNull();
			},
		);

		it.each(["close", "escape"])(
			"returns focus to the opener after %s",
			async (kind) => {
				api.getSiwcAccounts.mockResolvedValue(
					snapshot("authorization_required", []),
				);
				await openDialog();
				const opener = find<HTMLElement>("siwc-connect-open");
				const dialog = document.querySelector('[role="dialog"]');
				if (kind === "escape")
					document.dispatchEvent(
						new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
					);
				else
					Array.from(
						dialog?.querySelectorAll<HTMLButtonElement>("button") ?? [],
					)
						.find(
							(el) =>
								el.textContent?.trim() === en.providers.siwc.connect.close,
						)
						?.click();
				await vi.waitFor(() => expect(document.activeElement).toBe(opener));
			},
		);

		it("copies the exact command and confirms it", async () => {
			api.getSiwcAccounts.mockResolvedValue(
				snapshot("authorization_required", []),
			);
			const writeText = vi.fn().mockResolvedValue(undefined);
			Object.defineProperty(navigator, "clipboard", {
				configurable: true,
				value: { writeText },
			});
			await openDialog();
			await typeTarget("admin@rook-vm");
			find<HTMLButtonElement>("siwc-connect-copy")?.click();
			await flushPromises();
			expect(writeText).toHaveBeenCalledExactlyOnceWith(
				`rook auth siwc connect --to admin@rook-vm --expect-host-id ${HOST_ID}`,
			);
			const status = find("siwc-connect-copy-status");
			expect(status?.getAttribute("role")).toBe("status");
			expect(status?.textContent).toBe(en.providers.siwc.connect.copied);
		});

		it("reports a copy failure with a manual fallback", async () => {
			api.getSiwcAccounts.mockResolvedValue(
				snapshot("authorization_required", []),
			);
			Object.defineProperty(navigator, "clipboard", {
				configurable: true,
				value: { writeText: vi.fn().mockRejectedValue(new Error("denied")) },
			});
			await openDialog();
			await typeTarget("admin@rook-vm");
			find<HTMLButtonElement>("siwc-connect-copy")?.click();
			await flushPromises();
			expect(find("siwc-connect-copy-status")?.textContent).toBe(
				en.providers.siwc.connect.copyFailed,
			);
		});

		it("checks status honestly: waiting, then imported, then a failed check", async () => {
			const imported = {
				...account("ready"),
				label: "Laptop sign-in",
			};
			api.getSiwcAccounts
				.mockResolvedValueOnce(snapshot("authorization_required", []))
				.mockResolvedValueOnce(snapshot("authorization_required", []))
				.mockResolvedValueOnce(snapshot("ready", [imported]))
				.mockRejectedValueOnce(new Error("runtime offline"));
			await openDialog();
			const check = () => {
				find<HTMLButtonElement>("siwc-connect-check")?.click();
				return flushPromises();
			};

			await check();
			const status = () => find("siwc-connect-status");
			expect(status()?.getAttribute("role")).toBe("status");
			expect(status()?.textContent).toBe(en.providers.siwc.connect.waiting);

			await check();
			expect(status()?.textContent).toBe(
				en.providers.siwc.connect.imported.replace("{label}", "Laptop sign-in"),
			);

			await check();
			expect(status()?.textContent).toBe(en.providers.siwc.connect.checkFailed);
			expect(api.getSiwcAccounts).toHaveBeenCalledTimes(4);
		});

		it("moves focus into the dialog and labels the destination field", async () => {
			api.getSiwcAccounts.mockResolvedValue(
				snapshot("authorization_required", []),
			);
			await openDialog();
			const dialog = document.querySelector('[role="dialog"]');
			expect(dialog?.contains(document.activeElement)).toBe(true);
			const input = find<HTMLInputElement>("siwc-connect-target");
			const label = document.querySelector(`label[for="${input?.id}"]`);
			expect(label?.textContent?.trim()).toBe(
				en.providers.siwc.connect.targetLabel,
			);
		});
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

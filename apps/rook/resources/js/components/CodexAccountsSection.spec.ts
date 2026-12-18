import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import CodexAccountsSection from "@/components/CodexAccountsSection.vue";
import en from "@/locales/en.json";

const api = vi.hoisted(() => ({
	getCodexAccounts: vi.fn(),
	startCodexLogin: vi.fn(),
	reauthenticateCodexAccount: vi.fn(),
	cancelCodexLogin: vi.fn(),
	disconnectCodexAccount: vi.fn(),
}));
vi.mock("@/lib/api", () => ({ useApi: () => api }));

const browser = vi.hoisted(() => ({ isLoopbackBrowser: vi.fn(() => true) }));
vi.mock("@/lib/browserHost", () => browser);

function mountSection() {
	return mount(CodexAccountsSection, {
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

afterEach(() => {
	vi.clearAllMocks();
	vi.useRealTimers();
	browser.isLoopbackBrowser.mockReturnValue(true);
});

describe("CodexAccountsSection", () => {
	it("loads and renders linked accounts with search filtering", async () => {
		api.getCodexAccounts.mockResolvedValueOnce({
			enabled: true,
			accounts: [
				{
					id: "acc-1",
					email: "alice@example.com",
					planType: "plus",
				},
				{
					id: "acc-2",
					email: "bob@example.com",
					planType: "free",
				},
			],
			attempt: null,
		});

		const wrapper = mountSection();
		await flushPromises();

		expect(
			wrapper.find('[data-testid="codex-account-row-acc-1"]').exists(),
		).toBe(true);
		expect(
			wrapper.find('[data-testid="codex-account-row-acc-2"]').exists(),
		).toBe(true);

		const search = wrapper.get('[data-testid="codex-accounts-search"]');
		await search.setValue("alice");

		expect(
			wrapper.find('[data-testid="codex-account-row-acc-1"]').exists(),
		).toBe(true);
		expect(
			wrapper.find('[data-testid="codex-account-row-acc-2"]').exists(),
		).toBe(false);

		await search.setValue("nonexistent");
		expect(wrapper.find('[data-testid="codex-search-empty"]').exists()).toBe(
			true,
		);
	});

	it("confirms and disconnects an account in place", async () => {
		api.getCodexAccounts
			.mockResolvedValueOnce({
				enabled: true,
				accounts: [{ id: "acc-1", email: "alice@example.com" }],
				attempt: null,
			})
			.mockResolvedValueOnce({
				enabled: true,
				accounts: [],
				attempt: null,
			});
		api.disconnectCodexAccount.mockResolvedValueOnce(undefined);

		const wrapper = mountSection();
		await flushPromises();

		await wrapper
			.get('[data-testid="codex-disconnect-acc-1"]')
			.trigger("click");
		expect(api.disconnectCodexAccount).not.toHaveBeenCalled();

		await wrapper
			.get('[data-testid="codex-disconnect-confirm"]')
			.trigger("click");
		await flushPromises();

		expect(api.disconnectCodexAccount).toHaveBeenCalledWith("acc-1");
		expect(wrapper.find('[data-testid="codex-empty-state"]').exists()).toBe(
			true,
		);
	});

	it("keeps a disconnect failure visible when the account refresh succeeds", async () => {
		const snapshot = {
			enabled: true,
			accounts: [{ id: "acc-1", email: "alice@example.com" }],
			attempt: null,
		};
		api.getCodexAccounts
			.mockResolvedValueOnce(snapshot)
			.mockResolvedValueOnce(snapshot);
		api.disconnectCodexAccount.mockRejectedValueOnce(
			new Error("request failed"),
		);

		const wrapper = mountSection();
		await flushPromises();
		await wrapper
			.get('[data-testid="codex-disconnect-acc-1"]')
			.trigger("click");
		await wrapper
			.get('[data-testid="codex-disconnect-confirm"]')
			.trigger("click");
		await flushPromises();

		expect(wrapper.text()).toContain(en.providers.codex.error);
		expect(
			wrapper.find('[data-testid="codex-account-row-acc-1"]').exists(),
		).toBe(true);
	});

	it("starts an OAuth login and displays the continue link and cancel control", async () => {
		api.getCodexAccounts
			.mockResolvedValueOnce({ enabled: true, accounts: [], attempt: null })
			.mockResolvedValueOnce({
				enabled: true,
				accounts: [],
				attempt: { id: "attempt-1", status: "pending" },
			});
		api.startCodexLogin.mockResolvedValueOnce({
			id: "attempt-1",
			authUrl: "https://auth.openai.com/oauth/authorize?state=abc",
		});

		const wrapper = mountSection();
		await flushPromises();

		await wrapper.get('[data-testid="codex-start"]').trigger("click");
		await flushPromises();

		const link = wrapper.find(
			'a[href="https://auth.openai.com/oauth/authorize?state=abc"]',
		);
		expect(link.exists()).toBe(true);
		expect(wrapper.find('[data-testid="codex-cancel"]').exists()).toBe(true);
	});

	it("reauthenticates the selected account and shows the ChatGPT link", async () => {
		api.getCodexAccounts
			.mockResolvedValueOnce({
				enabled: true,
				accounts: [{ id: "acc-1", email: "alice@example.com" }],
				attempt: null,
			})
			.mockResolvedValueOnce({
				enabled: true,
				accounts: [{ id: "acc-1", email: "alice@example.com" }],
				attempt: { id: "reauth-1", status: "pending" },
			});
		api.reauthenticateCodexAccount.mockResolvedValueOnce({
			id: "reauth-1",
			authUrl: "https://auth.openai.com/oauth/authorize?state=reauth-state",
		});

		const wrapper = mountSection();
		await flushPromises();
		await wrapper.get('[data-testid="codex-reauth-acc-1"]').trigger("click");
		await flushPromises();

		expect(api.reauthenticateCodexAccount).toHaveBeenCalledWith("acc-1");
		expect(
			wrapper
				.find(
					'a[href="https://auth.openai.com/oauth/authorize?state=reauth-state"]',
				)
				.exists(),
		).toBe(true);
		expect(wrapper.find('[data-testid="codex-cancel"]').exists()).toBe(true);
	});

	it("shows disabled and error states gracefully", async () => {
		api.getCodexAccounts.mockRejectedValueOnce(new Error("boom"));
		const wrapper = mountSection();
		await flushPromises();

		expect(wrapper.text()).toContain(en.providers.codex.error);

		api.getCodexAccounts.mockResolvedValueOnce({
			enabled: false,
			accounts: [],
			attempt: null,
		});
		await wrapper.get("button").trigger("click");
		await flushPromises();

		expect(wrapper.find('[data-testid="codex-disabled-notice"]').exists()).toBe(
			true,
		);
	});
});

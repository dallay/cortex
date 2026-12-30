import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import { browserNavigation } from "@/composables/useDashboardNavigation";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
import KeyDisplayCard from "./KeyDisplayCard.vue";

const mockPush = vi.fn();
let mockRouter: { push: typeof mockPush } | undefined = { push: mockPush };

vi.mock("vue-router", () => ({
	useRouter: () => mockRouter,
}));

describe("KeyDisplayCard", () => {
	beforeEach(() => {
		mockRouter = { push: mockPush };
		mockPush.mockReset();
		localStorage.clear();
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	it("renders a quickstart snippet and navigates to Playground with apiKeyId only", async () => {
		const onDone = vi.fn();
		const i18n = createI18n({
			legacy: false,
			locale: "en",
			messages: { en },
		});

		const wrapper = mount(KeyDisplayCard, {
			props: {
				apiKey: "rk_live_super_secret_plaintext",
				apiKeyId: "key-uuid-123",
				warning: "Save now",
				onDone,
			},
			global: { plugins: [i18n] },
		});

		expect(wrapper.get('[data-testid="api-key-display"]').text()).toBe(
			"rk_live_super_secret_plaintext",
		);
		expect(
			wrapper.get('[data-testid="key-quickstart-snippet"]').text(),
		).toContain("/v1/chat/completions");
		expect(
			wrapper.get('[data-testid="key-quickstart-snippet"]').text(),
		).not.toContain("rk_live_super_secret_plaintext");

		await wrapper
			.get('[data-testid="key-test-in-playground"]')
			.trigger("click");

		expect(onDone).toHaveBeenCalledOnce();
		expect(mockPush).toHaveBeenCalledWith({
			name: "Playground",
			query: { apiKeyId: "key-uuid-123" },
		});
		expect(JSON.stringify(mockPush.mock.calls)).not.toContain(
			"rk_live_super_secret_plaintext",
		);
	});

	it("navigates via full-page browser redirect with apiKeyId when vue-router is not installed (Inertia mode)", async () => {
		mockRouter = undefined;
		const assignSpy = vi
			.spyOn(browserNavigation, "assign")
			.mockImplementation(() => {});
		const consoleErrorSpy = vi
			.spyOn(console, "error")
			.mockImplementation(() => {});
		const onDone = vi.fn();
		const i18n = createI18n({
			legacy: false,
			locale: "en",
			messages: { en },
		});

		const wrapper = mount(KeyDisplayCard, {
			props: {
				apiKey: "rk_live_super_secret_plaintext",
				apiKeyId: "key-uuid-456",
				onDone,
			},
			global: { plugins: [i18n] },
		});

		await wrapper
			.get('[data-testid="key-test-in-playground"]')
			.trigger("click");

		expect(onDone).toHaveBeenCalledOnce();
		expect(mockPush).not.toHaveBeenCalled();
		expect(assignSpy).toHaveBeenCalledWith(
			"/dashboard/playground?apiKeyId=key-uuid-456",
		);
		expect(consoleErrorSpy).not.toHaveBeenCalled();
	});

	it.each([
		[
			"en",
			"Copy key",
			"Key copied",
			"Copy quickstart command",
			"Quickstart command copied",
		],
		[
			"es",
			"Copiar clave",
			"Clave copiada",
			"Copiar comando de inicio rápido",
			"Comando de inicio rápido copiado",
		],
	])(
		"distinguishes and copies the key and quickstart in %s",
		async (locale, keyLabel, keyCopied, snippetLabel, snippetCopied) => {
			const i18n = createI18n({ legacy: false, locale, messages: { en, es } });
			const key = "example-key-for-test";
			const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
			const writeText = vi.fn().mockResolvedValue(undefined);
			Object.defineProperty(navigator, "clipboard", {
				value: { writeText },
				configurable: true,
			});
			const wrapper = mount(KeyDisplayCard, {
				props: { apiKey: key },
				global: { plugins: [i18n] },
			});
			try {
				const keyButton = wrapper.get(`button[aria-label="${keyLabel}"]`);
				const snippetButton = wrapper.get(
					`button[aria-label="${snippetLabel}"]`,
				);
				const snippet = wrapper
					.get('[data-testid="key-quickstart-snippet"]')
					.text();
				expect(snippet).not.toContain(key);
				await keyButton.trigger("click");
				await flushPromises();
				expect(writeText).toHaveBeenNthCalledWith(1, key);
				expect(keyButton.attributes("aria-label")).toBe(keyCopied);
				expect(snippetButton.attributes("aria-label")).toBe(snippetLabel);
				await snippetButton.trigger("click");
				await flushPromises();
				expect(writeText).toHaveBeenNthCalledWith(2, snippet);
				expect(writeText).toHaveBeenCalledTimes(2);
				expect(snippetButton.attributes("aria-label")).toBe(snippetCopied);
			} finally {
				wrapper.unmount();
				if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
				else Reflect.deleteProperty(navigator, "clipboard");
			}
		},
	);
});

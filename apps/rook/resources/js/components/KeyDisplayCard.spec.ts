import { mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import KeyDisplayCard from "./KeyDisplayCard.vue";

const mockPush = vi.fn();

vi.mock("vue-router", () => ({
	useRouter: () => ({
		push: mockPush,
	}),
}));

describe("KeyDisplayCard", () => {
	beforeEach(() => {
		mockPush.mockReset();
		localStorage.clear();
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
});

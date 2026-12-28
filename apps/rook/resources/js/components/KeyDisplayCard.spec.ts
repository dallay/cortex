import { flushPromises, mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import { createI18n } from "vue-i18n";
import { createMemoryHistory, createRouter } from "vue-router";
import en from "@/locales/en.json";
import KeyDisplayCard from "./KeyDisplayCard.vue";

function makeI18n() {
	return createI18n({
		legacy: false,
		locale: "en",
		messages: { en },
	});
}

describe("KeyDisplayCard", () => {
	it("navigates to /playground with apiKeyId and never exposes plaintext key in the URL", async () => {
		const router = createRouter({
			history: createMemoryHistory(),
			routes: [
				{
					path: "/api-keys",
					name: "API Keys",
					component: { template: "<div />" },
				},
				{
					path: "/playground",
					name: "Playground",
					component: { template: "<div />" },
				},
			],
		});
		await router.push("/api-keys");
		await router.isReady();

		const secretKey = "rk_live_super_secret_plaintext_value";
		const wrapper = mount(KeyDisplayCard, {
			props: {
				apiKey: secretKey,
				apiKeyId: "key-abc-123",
			},
			global: {
				plugins: [makeI18n(), router],
			},
		});

		expect(wrapper.get('[data-testid="api-key-display"]').text()).toBe(
			secretKey,
		);
		expect(
			wrapper.get('[data-testid="api-key-quickstart"]').text(),
		).not.toContain(secretKey);

		await wrapper
			.get('[data-testid="key-test-in-playground"]')
			.trigger("click");
		await flushPromises();

		expect(router.currentRoute.value.name).toBe("Playground");
		expect(router.currentRoute.value.query.apiKeyId).toBe("key-abc-123");
		expect(router.currentRoute.value.fullPath).not.toContain(secretKey);
	});
});

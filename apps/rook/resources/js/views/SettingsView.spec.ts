import { flushPromises, mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import type { HealthResponse, RuntimeSettingsResponse } from "@/lib/api";
import en from "@/locales/en.json";
import SettingsView from "./SettingsView.vue";

const mockGetHealth = vi.fn<() => Promise<HealthResponse>>();
const mockGetSettings = vi.fn<() => Promise<RuntimeSettingsResponse>>();

vi.mock("@/lib/api", () => ({
	useApi: () => ({
		getHealth: mockGetHealth,
		getSettings: mockGetSettings,
	}),
}));

const sampleHealth: HealthResponse = {
	status: "healthy",
	app_name: "Rook",
	version: "0.3.0",
	providers: [],
};

const sampleRuntimeSettings: RuntimeSettingsResponse = {
	server: {
		host: "127.0.0.1",
		port: 3773,
	},
	routing: {
		strategy: "priority",
	},
	cache: {
		enabled: true,
		ttl_secs: 300,
	},
	telemetry: {
		enabled: true,
	},
	rate_limiting: {
		enabled: false,
	},
	auth: {
		api_keys: {
			enabled: true,
		},
	},
};

describe("SettingsView", () => {
	let storageMock: Record<string, string>;

	beforeEach(() => {
		storageMock = {};
		mockGetHealth.mockReset();
		mockGetSettings.mockReset();
		mockGetHealth.mockResolvedValue(sampleHealth);
		mockGetSettings.mockResolvedValue(sampleRuntimeSettings);
		Object.defineProperty(globalThis, "localStorage", {
			configurable: true,
			value: {
				getItem: (key: string) => storageMock[key] ?? null,
				setItem: (key: string, value: string) => {
					storageMock[key] = value;
				},
				removeItem: (key: string) => {
					delete storageMock[key];
				},
				clear: () => {
					storageMock = {};
				},
			},
		});
	});

	function createTestI18n() {
		return createI18n({
			legacy: false,
			locale: "en",
			messages: { en },
		});
	}

	it("validates, saves, and confirms a browser-local custom base URL", async () => {
		const wrapper = mount(SettingsView, {
			props: {
				initialHealth: sampleHealth,
				initialRuntimeSettings: sampleRuntimeSettings,
			},
			global: {
				plugins: [createTestI18n()],
			},
		});

		const input = wrapper.find("input#settings-base-url");
		expect(input.exists()).toBe(true);
		expect(wrapper.text()).toContain("Stored only in this browser");

		// Invalid URL shows an alert and does not mutate localStorage
		await input.setValue("not-a-valid-url");
		const saveButton = wrapper
			.findAll("button")
			.find((b) => b.text().trim() === "Save");
		expect(saveButton).toBeDefined();
		await saveButton?.trigger("click");

		expect(storageMock["rook-api-base-url"]).toBeUndefined();
		expect(wrapper.find('[role="alert"]').text()).toContain(
			"Enter a valid http:// or https:// URL.",
		);

		// Valid URL persists to localStorage and displays confirmation
		await input.setValue("https://new-api.local/");
		await saveButton?.trigger("click");

		expect(storageMock["rook-api-base-url"]).toBe("https://new-api.local");
		expect(wrapper.find('[role="alert"]').exists()).toBe(false);
		expect(wrapper.find('[role="status"]').text()).toContain(
			"Saved browser override.",
		);
	});

	it("resets the browser base URL override and shows reset confirmation", async () => {
		storageMock["rook-api-base-url"] = "https://gateway.internal.example/v1";

		const wrapper = mount(SettingsView, {
			props: {
				initialHealth: sampleHealth,
				initialRuntimeSettings: sampleRuntimeSettings,
			},
			global: {
				plugins: [createTestI18n()],
			},
		});

		const input = wrapper.find("input#settings-base-url");
		expect((input.element as HTMLInputElement).value).toBe(
			"https://gateway.internal.example/v1",
		);

		const resetButton = wrapper
			.findAll("button")
			.find((b) => b.text().trim() === "Reset");
		expect(resetButton).toBeDefined();
		await resetButton?.trigger("click");

		expect(storageMock["rook-api-base-url"]).toBeUndefined();
		expect((input.element as HTMLInputElement).value).toBe("");
		expect(wrapper.find('[role="status"]').text()).toContain(
			"Reset to auto-detected URL.",
		);
	});

	it("renders read-only runtime settings from Inertia props without legacy no-op controls", () => {
		const wrapper = mount(SettingsView, {
			props: {
				initialHealth: sampleHealth,
				initialRuntimeSettings: sampleRuntimeSettings,
			},
			global: {
				plugins: [createTestI18n()],
			},
		});

		expect(mockGetSettings).not.toHaveBeenCalled();

		const text = wrapper.text();
		expect(text).toContain("Runtime Configuration");
		expect(text).toContain("config.toml");
		expect(text).toContain("127.0.0.1");
		expect(text).toContain("3773");
		expect(text).toContain("priority");
		expect(text).toContain("Enabled · 300s TTL");
		expect(text).toContain("Disabled");

		// Legacy hardcoded/no-op controls are gone
		expect(wrapper.find("input#settings-port").exists()).toBe(false);
		expect(wrapper.find("input#settings-audit-log").exists()).toBe(false);
		expect(wrapper.find("input#settings-metrics").exists()).toBe(false);
		expect(wrapper.find("select#settings-log-level").exists()).toBe(false);
		expect(wrapper.find("input#settings-max-concurrent").exists()).toBe(false);
	});

	it("fetches runtime settings via GET /api/settings in SPA mode", async () => {
		let resolveSettings:
			| ((value: typeof sampleRuntimeSettings) => void)
			| undefined;
		mockGetSettings.mockImplementation(
			() =>
				new Promise((resolve) => {
					resolveSettings = resolve;
				}),
		);

		const wrapper = mount(SettingsView, {
			global: {
				plugins: [createTestI18n()],
			},
		});

		const loadingStatus = wrapper.get('[role="status"]');
		expect(loadingStatus.attributes("aria-live")).toBe("polite");
		expect(loadingStatus.text()).toContain("Loading runtime configuration");

		resolveSettings?.({
			server: { host: "0.0.0.0", port: 4444 },
			routing: { strategy: "round-robin" },
			cache: { enabled: false, ttl_secs: 60 },
			telemetry: { enabled: false },
			rate_limiting: { enabled: true },
			auth: { api_keys: { enabled: false } },
		});

		await flushPromises();

		expect(mockGetSettings).toHaveBeenCalledTimes(1);
		const text = wrapper.text();
		expect(text).toContain("0.0.0.0");
		expect(text).toContain("4444");
		expect(text).toContain("round-robin");
	});
});

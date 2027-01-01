import { flushPromises, mount } from "@vue/test-utils";
import { describe, expect, it, vi } from "vitest";
import { defineComponent, h } from "vue";
import { createI18n } from "vue-i18n";
import { createMemoryHistory, createRouter, RouterView } from "vue-router";
import en from "@/locales/en.json";
import es from "@/locales/es.json";
import SidebarLayout from "./index.vue";

vi.mock("@/components/AppSidebar.vue", () => ({
	default: defineComponent({
		setup: () => () => h("aside", { "data-testid": "app-sidebar" }),
	}),
}));

vi.mock("@/components/ui/locale-switcher", () => ({
	LocaleSwitcher: defineComponent({
		setup: () => () => h("div", { "data-testid": "locale-switcher" }),
	}),
}));

vi.mock("@/components/ui/theme-toggle/ThemeToggle.vue", () => ({
	default: defineComponent({
		setup: () => () => h("div", { "data-testid": "theme-toggle" }),
	}),
}));

vi.mock("@/components/ui/separator", () => ({
	Separator: defineComponent({
		setup: () => () => h("span"),
	}),
}));

vi.mock("@/components/ui/sidebar", () => {
	const passthrough = { template: "<div><slot /></div>" };
	return {
		SidebarInset: passthrough,
		SidebarProvider: passthrough,
		SidebarTrigger: { template: "<button />" },
	};
});

vi.mock("@/components/ui/breadcrumb", () => ({
	Breadcrumb: { template: '<nav aria-label="breadcrumb"><slot /></nav>' },
	BreadcrumbList: { template: "<ol><slot /></ol>" },
	BreadcrumbItem: { template: '<li data-testid="crumb-item"><slot /></li>' },
	BreadcrumbLink: {
		template: '<span data-testid="crumb-link"><slot /></span>',
	},
	BreadcrumbPage: {
		template: '<span data-testid="crumb-page"><slot /></span>',
	},
	BreadcrumbSeparator: {
		template: '<li data-testid="crumb-separator">/</li>',
	},
}));

const DummyPage = defineComponent({
	setup: () => () => h("div", "page"),
});

function buildTestRouter() {
	return createRouter({
		history: createMemoryHistory(),
		routes: [
			{
				path: "/",
				component: SidebarLayout,
				children: [
					{
						path: "",
						name: "Home",
						component: DummyPage,
						meta: { title: "nav.home" },
					},
					{
						path: "endpoints",
						name: "Endpoints",
						component: DummyPage,
						meta: { title: "nav.endpoints" },
					},
					{
						path: "api-keys",
						name: "API Keys",
						component: DummyPage,
						meta: { title: "nav.apiKeys" },
					},
					{
						path: "api-keys/new",
						name: "API Keys Create",
						component: DummyPage,
						meta: { title: "breadcrumb.apiKeysCreate" },
					},
					{
						path: "providers",
						meta: { title: "providers.catalog.title" },
						children: [
							{
								path: "",
								name: "Providers",
								component: DummyPage,
								meta: { title: "providers.catalog.title" },
							},
							{
								path: ":providerKind",
								name: "Provider Details",
								component: DummyPage,
								meta: { title: "providers.details.title", breadcrumb: true },
							},
							{
								path: "quota",
								name: "Providers Quota",
								component: DummyPage,
								meta: { title: "providers.quota.title" },
							},
						],
					},
					{
						path: "combos",
						name: "Combos",
						component: DummyPage,
						meta: { title: "nav.combos" },
					},
					{
						path: "model-aliases",
						name: "Model Aliases",
						component: DummyPage,
						meta: { title: "nav.modelAliases" },
					},
					{
						path: "usage",
						name: "Usage",
						component: DummyPage,
						meta: { title: "nav.usage" },
					},
					{
						path: "rate-limits",
						name: "Rate Limits",
						component: DummyPage,
						meta: { title: "nav.rateLimits" },
					},
					{
						path: "cache",
						name: "Cache",
						component: DummyPage,
						meta: { title: "nav.cache" },
					},
					{
						path: "resilience",
						name: "Resilience",
						component: DummyPage,
						meta: { title: "nav.resilience" },
					},
					{
						path: "telemetry",
						name: "Telemetry",
						component: DummyPage,
						meta: { title: "nav.telemetry" },
					},
					{
						path: "settings",
						name: "Settings",
						component: DummyPage,
						meta: { title: "nav.settings" },
					},
				],
			},
		],
	});
}

async function mountAt(path: string, locale: "en" | "es") {
	const router = buildTestRouter();
	await router.push(path);
	await router.isReady();
	const i18n = createI18n({
		legacy: false,
		locale,
		messages: { en, es },
	});
	const wrapper = mount(RouterView, {
		global: { plugins: [router, i18n] },
	});
	await flushPromises();
	return wrapper;
}

describe("views/sidebar/index.vue breadcrumbs", () => {
	it.each([
		["en", "Home"],
		["es", "Inicio"],
	] as const)(
		"renders a single Home breadcrumb on / in %s without duplicating Home > Home",
		async (locale, expectedHome) => {
			const wrapper = await mountAt("/", locale);
			const items = wrapper.findAll('[data-testid="crumb-item"]');
			expect(items.map((item) => item.text())).toEqual([expectedHome]);
			expect(wrapper.findAll('[data-testid="crumb-separator"]')).toHaveLength(
				0,
			);
			expect(wrapper.get('[data-testid="crumb-page"]').text()).toBe(
				expectedHome,
			);
		},
	);

	it.each([
		["/endpoints", "Endpoints", "Endpoints"],
		["/api-keys", "API Keys", "Claves API"],
		["/api-keys/new", "Create New Key", "Crear Nueva Clave"],
		["/combos", "Combos", "Combos"],
		["/model-aliases", "Model Aliases", "Aliases de modelo"],
		["/usage", "Usage", "Uso"],
		["/rate-limits", "Rate Limits", "Límites de solicitudes"],
		["/cache", "Cache", "Caché"],
		["/resilience", "Resilience", "Resiliencia"],
		["/telemetry", "Telemetry", "Telemetría"],
		["/settings", "Settings", "Configuración"],
	])(
		"renders localized 2-level breadcrumb for %s in English and Spanish",
		async (path, expectedEn, expectedEs) => {
			const enWrapper = await mountAt(path, "en");
			expect(
				enWrapper
					.findAll('[data-testid="crumb-item"]')
					.map((item) => item.text()),
			).toEqual(["Home", expectedEn]);

			const esWrapper = await mountAt(path, "es");
			expect(
				esWrapper
					.findAll('[data-testid="crumb-item"]')
					.map((item) => item.text()),
			).toEqual(["Inicio", expectedEs]);
		},
	);

	it("preserves 3-level breadcrumb on provider detail routes", async () => {
		const wrapper = await mountAt("/providers/openai", "es");
		expect(
			wrapper.findAll('[data-testid="crumb-item"]').map((item) => item.text()),
		).toEqual(["Inicio", "Proveedores", "OpenAI"]);
	});

	it("renders localized skip link, top-level header outside main, and a single main landmark", async () => {
		const wrapper = await mountAt("/endpoints", "en");
		expect(wrapper.findAll("main")).toHaveLength(1);
		const main = wrapper.get("main#main-content");
		expect(main.attributes("tabindex")).toBe("-1");
		expect(wrapper.get("header").element.closest("main")).toBeNull();
		expect(wrapper.get('a[href="#main-content"]').text()).toBe(
			"Skip to main content",
		);
	});
});

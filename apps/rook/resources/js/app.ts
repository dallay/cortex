import { createInertiaApp, http } from "@inertiajs/vue3";
import { createPinia } from "pinia";
import { createApp, type DefineComponent, h, type Ref, watch } from "vue";
import App from "./App.vue";
import { i18n } from "./i18n";
import router from "./router";
import "./style.css";
import { setInertiaCsrfToken } from "@/lib/inertiaCsrf";
import { useThemeStore } from "@/stores/theme";

const root = document.querySelector<HTMLElement>("#app");
const inertiaPageScript = document.querySelector<HTMLScriptElement>(
	'script[data-page][type="application/json"]',
);

if (!root) throw new Error("Dashboard root element is missing");

if (inertiaPageScript) {
	type InertiaOptions = NonNullable<Parameters<typeof createInertiaApp>[0]>;
	type InitialPage = NonNullable<InertiaOptions["page"]>;
	const pageJson: unknown = JSON.parse(inertiaPageScript.textContent ?? "");
	if (
		typeof pageJson !== "object" ||
		pageJson === null ||
		!("component" in pageJson) ||
		!("props" in pageJson) ||
		!("url" in pageJson)
	) {
		throw new Error("Laravel returned an invalid Inertia page payload");
	}
	const initialPage = pageJson as InitialPage;

	http.onResponse((response) => {
		const rotatedToken =
			response.headers["x-csrf-token"] ?? response.headers["X-CSRF-Token"];
		if (rotatedToken) setInertiaCsrfToken(rotatedToken);
		return response;
	});

	const pages = import.meta.glob<{ default: DefineComponent }>(
		"./pages/**/*.vue",
	);
	void createInertiaApp({
		page: initialPage,
		resolve: async (name) => {
			const resolvePage = pages[`./pages/${name}.vue`];
			if (!resolvePage) throw new Error(`Unknown Inertia page: ${name}`);
			return (await resolvePage()).default;
		},
		title: (title) => (title ? `${title} · Rook` : "Rook Dashboard"),
		setup({ el, App: InertiaApp, props, plugin }) {
			if (!el) return;
			const pinia = createPinia();
			const app = createApp({ render: () => h(InertiaApp, props) });
			app.use(plugin);
			app.use(pinia);
			app.use(i18n);
			watch(
				i18n.global.locale as unknown as Ref<string>,
				(locale) => {
					document.documentElement.lang = locale;
				},
				{ immediate: true },
			);
			useThemeStore(pinia).init();
			app.mount(el);
		},
	});
} else {
	const app = createApp(App);
	const pinia = createPinia();

	app.use(pinia);
	app.use(router);
	app.use(i18n);

	const themeStore = useThemeStore();
	themeStore.init();

	app.mount(root);
}

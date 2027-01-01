import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { describe, expect, it, vi } from "vitest";
import { defineComponent, h } from "vue";
import { createI18n } from "vue-i18n";
import { createMemoryHistory, createRouter } from "vue-router";
import en from "@/locales/en.json";
import { useAuthStore } from "@/stores/auth";
import LoginView from "./LoginView.vue";

const inertiaFormState = vi.hoisted(() => ({
	forms: [] as Array<{
		data: Record<string, unknown>;
		errors: Record<string, string>;
		post: ReturnType<typeof vi.fn>;
	}>,
}));
const inertiaCsrfState = vi.hoisted(() => ({
	getToken: vi.fn(),
}));

vi.mock("@/lib/inertiaCsrf", () => ({
	getInertiaCsrfToken: inertiaCsrfState.getToken,
}));

vi.mock("@inertiajs/vue3", async () => {
	const { reactive } = await import("vue");
	return {
		useForm: (data: Record<string, unknown>) => {
			const form = reactive({
				...data,
				processing: false,
				errors: {} as Record<string, string>,
				post: vi.fn(),
				clearErrors: vi.fn((...fields: string[]) => {
					for (const field of fields) delete form.errors[field];
				}),
			});
			inertiaFormState.forms.push({
				data: form as unknown as Record<string, unknown>,
				errors: form.errors,
				post: form.post,
			});
			return form;
		},
	};
});

// Stub heavy UI primitives that pull in class-variance-authority
vi.mock("@/components/ui/button", () => ({
	Button: defineComponent({
		props: { disabled: Boolean },
		setup(props, { slots }) {
			return () =>
				h(
					"button",
					{ type: "submit", disabled: props.disabled },
					slots.default?.(),
				);
		},
	}),
}));
vi.mock("@/components/ui/input", () => ({
	Input: defineComponent({
		props: {
			id: String,
			type: String,
			modelValue: String,
			class: String,
			autocomplete: String,
			required: Boolean,
		},
		emits: ["update:modelValue"],
		setup(props, { emit }) {
			return () =>
				h("input", {
					id: props.id,
					type: props.type ?? "text",
					value: props.modelValue,
					onInput: (e: Event) =>
						emit("update:modelValue", (e.target as HTMLInputElement).value),
				});
		},
	}),
}));
vi.mock("@/components/ui/label", () => ({
	Label: defineComponent({
		props: { for: String },
		setup(_, { slots }) {
			return () => h("label", slots.default?.());
		},
	}),
}));
vi.mock("@lucide/vue", () => {
	const icon = defineComponent({ setup: () => () => h("span") });
	return { Lock: icon, Eye: icon, EyeOff: icon, ShieldCheck: icon };
});

const i18n = createI18n({ legacy: false, locale: "en", messages: { en } });

const router = createRouter({
	history: createMemoryHistory(),
	routes: [
		{ path: "/", name: "Home", component: { template: "<div/>" } },
		{ path: "/login", name: "Login", component: LoginView },
	],
});

describe("LoginView", () => {
	it("renders first-time admin setup when bootstrap is required", async () => {
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = true;

		const wrapper = mount(LoginView, {
			global: { plugins: [pinia, router, i18n] },
		});

		expect(wrapper.get("h1").text()).toContain("Set admin password");
		expect(wrapper.text()).toContain(
			"You must set the admin password before using Rook",
		);
		expect(wrapper.get("input#setup-password").attributes("type")).toBe(
			"password",
		);
		expect(wrapper.get('button[type="submit"]').text()).toContain(
			"Set password",
		);
	});

	it("uses bootstrap state supplied by the Inertia page", () => {
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = false;

		const wrapper = mount(LoginView, {
			props: { bootstrapRequired: true },
			global: { plugins: [pinia, router, i18n] },
		});

		expect(wrapper.get("h1").text()).toContain("Set admin password");
		expect(wrapper.find("input#setup-token").exists()).toBe(true);
	});

	it("submits login through Inertia instead of the JSON auth store", async () => {
		inertiaFormState.forms.length = 0;
		inertiaCsrfState.getToken.mockResolvedValue("unit-test-token");
		const syntheticPassword = globalThis.crypto.randomUUID();
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = false;
		const login = vi.spyOn(auth, "login");

		const wrapper = mount(LoginView, {
			props: { bootstrapRequired: false, inertiaPage: true },
			global: { plugins: [pinia, router, i18n] },
		});
		await wrapper.get("input#login-password").setValue(syntheticPassword);
		await wrapper.get("form").trigger("submit.prevent");
		await flushPromises();

		const loginForm = inertiaFormState.forms.find(
			(form) => form.data.username === "admin",
		);
		expect(loginForm?.data.password).toBe(syntheticPassword);
		expect(loginForm?.post).toHaveBeenCalledWith(
			"/login",
			expect.objectContaining({
				headers: { "X-CSRF-Token": "unit-test-token" },
				preserveScroll: true,
			}),
		);
		if (!loginForm) throw new Error("login Inertia form was not created");
		loginForm.errors.password = "invalid_credentials";
		await flushPromises();
		expect(wrapper.get("input#login-password").attributes("aria-invalid")).toBe(
			"true",
		);
		expect(
			wrapper.get("input#login-password").attributes("aria-describedby"),
		).toBe("login-error");
		expect(wrapper.get("#login-error").attributes("role")).toBe("alert");
		expect(wrapper.get("#login-error").text()).toContain(
			"Invalid username or password.",
		);
		expect(login).not.toHaveBeenCalled();
	});

	it("submits bootstrap fields through Inertia", async () => {
		inertiaFormState.forms.length = 0;
		inertiaCsrfState.getToken.mockResolvedValue("unit-test-token");
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = true;

		const wrapper = mount(LoginView, {
			props: { bootstrapRequired: true, inertiaPage: true },
			global: { plugins: [pinia, i18n] },
		});
		const setupToken = `setup-${Date.now()}`;
		const setupPassword = globalThis.crypto.randomUUID();
		await wrapper.get("input#setup-token").setValue(setupToken);
		await wrapper.get("input#setup-password").setValue(setupPassword);
		await wrapper.get("input#setup-confirm").setValue(setupPassword);
		await wrapper.get("form").trigger("submit.prevent");
		await flushPromises();

		const setupForm = inertiaFormState.forms.find(
			(form) => "setup_token" in form.data,
		);
		expect(setupForm?.data.setup_token).toBe(setupToken);
		expect(setupForm?.data.password).toBe(setupPassword);
		expect(setupForm?.post).toHaveBeenCalledWith(
			"/api/bootstrap/setup",
			expect.objectContaining({
				headers: { "X-CSRF-Token": "unit-test-token" },
				preserveScroll: true,
			}),
		);
	});

	it("renders a token input field in bootstrap mode so user can paste the setup token from server logs", async () => {
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = true;

		const wrapper = mount(LoginView, {
			global: { plugins: [pinia, router, i18n] },
		});

		// The setup token is out-of-band — printed to server logs at startup.
		// User must paste it into the form manually.
		expect(wrapper.get("input#setup-token")).toBeTruthy();
	});

	it("renders normal admin login when bootstrap is complete", async () => {
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = false;

		const wrapper = mount(LoginView, {
			global: { plugins: [pinia, router, i18n] },
		});

		expect(wrapper.get("h1").text()).toContain("Admin login");
		expect(wrapper.text()).toContain("Sign in with the admin password");
		expect(wrapper.get("input#login-password").attributes("type")).toBe(
			"password",
		);
	});

	it("displays login error when auth.login fails", async () => {
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = false;
		auth.error = null;
		vi.spyOn(auth, "login").mockImplementationOnce(async () => {
			auth.error = "Invalid password entered";
			throw new Error("Invalid password entered");
		});

		const wrapper = mount(LoginView, {
			global: { plugins: [pinia, router, i18n] },
		});

		const form = wrapper.get("form");
		await form.trigger("submit.prevent");
		await flushPromises();

		expect(auth.login).toHaveBeenCalled();
		expect(wrapper.text()).toContain("Invalid password entered");
	});

	it("submits login form and calls auth.login", async () => {
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = false;
		vi.spyOn(auth, "login").mockResolvedValueOnce(undefined);

		const wrapper = mount(LoginView, {
			global: { plugins: [pinia, router, i18n] },
		});

		const form = wrapper.get("form");
		await form.trigger("submit.prevent");
		await flushPromises();

		expect(auth.login).toHaveBeenCalled();
		expect(router.currentRoute.value.name).toBe("Home");
	});

	it("shows setup error when password is too short", async () => {
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = true;

		const wrapper = mount(LoginView, {
			global: { plugins: [pinia, router, i18n] },
		});

		// Passwords match but too short (< 12 chars)
		await wrapper.find("input#setup-password").setValue("short");
		await wrapper.find("input#setup-confirm").setValue("short");

		const form = wrapper.get("form");
		await form.trigger("submit.prevent");

		expect(wrapper.get("#setup-error").attributes("role")).toBe("alert");
		expect(wrapper.text()).toContain("Password must be at least 12 characters");

		await wrapper.find("input#setup-confirm").setValue("different");
		expect(wrapper.get("#setup-confirm-error").attributes("role")).toBe(
			"alert",
		);
	});

	it("submits setup form with valid data and calls auth.setupAdminPassword", async () => {
		const pinia = createPinia();
		setActivePinia(pinia);
		const auth = useAuthStore();
		auth.bootstrapRequired = true;
		vi.spyOn(auth, "setupAdminPassword").mockResolvedValueOnce(undefined);

		const wrapper = mount(LoginView, {
			global: { plugins: [pinia, router, i18n] },
		});

		await wrapper.find("input#setup-token").setValue("setup-token-123");
		await wrapper
			.find("input#setup-password")
			.setValue("valid-secure-password-123");
		await wrapper
			.find("input#setup-confirm")
			.setValue("valid-secure-password-123");

		const form = wrapper.get("form");
		await form.trigger("submit.prevent");

		expect(auth.setupAdminPassword).toHaveBeenCalledWith(
			"setup-token-123",
			"valid-secure-password-123",
		);
	});

	it.each([false, true])(
		"exposes a single main landmark with id main-content when bootstrapRequired=%s",
		(bootstrapRequired) => {
			const pinia = createPinia();
			setActivePinia(pinia);
			const auth = useAuthStore();
			auth.bootstrapRequired = bootstrapRequired;

			const wrapper = mount(LoginView, {
				global: { plugins: [pinia, router, i18n] },
			});

			expect(wrapper.findAll("main")).toHaveLength(1);
			const main = wrapper.get("main#main-content");
			expect(main.attributes("tabindex")).toBe("-1");
		},
	);
});

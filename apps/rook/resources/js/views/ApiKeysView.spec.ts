import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, ref } from "vue";
import { createI18n } from "vue-i18n";
import { createMemoryHistory, createRouter } from "vue-router";
import { Dialog } from "@/components/ui/dialog";
import type { ApiKeyRecordResponse } from "@/lib/api";
import en from "@/locales/en.json";
import ApiKeysView from "./ApiKeysView.vue";

const mockInertiaVisit = vi.hoisted(() => vi.fn());

vi.mock("@inertiajs/vue3", () => ({
	router: {
		visit: mockInertiaVisit,
	},
}));

// Mock API client methods to prevent real HTTP calls.
// The real module is kept for the pure spending-budget conversion helpers so
// the view exercises the same USD → micro-USD conversion as production.
vi.mock("@/lib/api", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@/lib/api")>();
	return {
		...actual,
		useApi: () => ({
			getApiKeys: vi.fn().mockResolvedValue({
				keys: [],
				pagination: { total: 0, limit: 20, offset: 0 },
			}),
			createApiKey: vi
				.fn()
				.mockResolvedValue({ key: {}, plaintextKey: "test-key" }),
			updateApiKey: vi.fn().mockResolvedValue({}),
			revokeApiKey: vi.fn().mockResolvedValue(undefined),
			rotateApiKey: vi.fn().mockResolvedValue({
				key: { id: "rotated", keyPrefix: "new_key" },
				plaintextKey: "new_raw_key",
			}),
		}),
	};
});

// Stub UI primitives
vi.mock("@/components/ui/button", () => ({
	Button: defineComponent({
		props: { disabled: Boolean, variant: String, size: String },
		emits: ["click"],
		setup(props, { emit, slots }) {
			return () =>
				h(
					"button",
					{
						type: "button",
						disabled: props.disabled,
						onClick: () => emit("click"),
					},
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
			placeholder: String,
			class: String,
		},
		emits: ["update:modelValue"],
		setup(props, { expose }) {
			expose();
			return () =>
				h("input", {
					id: props.id,
					type: props.type ?? "text",
					value: props.modelValue,
				});
		},
	}),
}));
vi.mock("@/components/ui/dialog", () => ({
	Dialog: defineComponent({
		props: { open: Boolean, "onUpdate:open": Function },
		setup(_props, ctx) {
			return () => h("div", { role: "dialog" }, ctx.slots.default?.());
		},
	}),
	DialogContent: defineComponent({
		setup(_, ctx) {
			return () => h("div", ctx.slots.default?.());
		},
	}),
	DialogDescription: defineComponent({
		setup(_, ctx) {
			return () => h("p", ctx.slots.default?.());
		},
	}),
	DialogFooter: defineComponent({
		setup(_, ctx) {
			return () => h("div", ctx.slots.default?.());
		},
	}),
	DialogHeader: defineComponent({
		setup(_, ctx) {
			return () => h("div", ctx.slots.default?.());
		},
	}),
	DialogTitle: defineComponent({
		setup(_, ctx) {
			return () => h("h2", ctx.slots.default?.());
		},
	}),
}));
vi.mock("@/components/ui/select", () => ({
	Select: defineComponent({
		setup(_, { slots }) {
			return () => h("div", slots.default?.());
		},
	}),
	SelectContent: defineComponent({
		setup(_, { slots }) {
			return () => h("div", slots.default?.());
		},
	}),
	SelectGroup: defineComponent({
		setup(_, { slots }) {
			return () => h("div", slots.default?.());
		},
	}),
	SelectItem: defineComponent({
		props: { value: String },
		setup(_, { slots }) {
			return () => h("div", { value: "item" }, slots.default?.());
		},
	}),
	SelectLabel: defineComponent({
		setup(_, { slots }) {
			return () => h("span", slots.default?.());
		},
	}),
	SelectTrigger: defineComponent({
		setup(_, { slots }) {
			return () => h("button", slots.default?.());
		},
	}),
	SelectValue: defineComponent({
		setup(_, { slots }) {
			return () => h("span", slots.default?.());
		},
	}),
}));

vi.mock("@/components/ui/checkbox", () => ({
	Checkbox: defineComponent({
		props: { modelValue: Boolean, dataTestid: String },
		emits: ["update:modelValue"],
		setup(props, { emit }) {
			return () =>
				h("input", {
					type: "checkbox",
					checked: props.modelValue === true,
					"data-testid": props.dataTestid ?? "checkbox",
					onChange: (e: Event) =>
						emit("update:modelValue", (e.target as HTMLInputElement).checked),
				});
		},
	}),
}));

vi.mock("@/components/ui/badge", () => ({
	Badge: defineComponent({
		props: { variant: String, dataTestid: String, class: String },
		setup(props, { slots }) {
			return () =>
				h(
					"span",
					{ "data-testid": props.dataTestid ?? "badge" },
					slots.default?.() ?? [],
				);
		},
	}),
}));

vi.mock("@/components/StatusBadge", () => ({
	default: defineComponent({
		props: { status: String },
		setup(props) {
			return () => h("span", { "data-testid": "status-badge" }, props.status);
		},
	}),
}));
vi.mock("@lucide/vue", () => {
	const icon = defineComponent({ setup: () => () => h("span") });
	return {
		Plus: icon,
		Copy: icon,
		Key: icon,
		AlertTriangle: icon,
		AlertCircle: icon,
		RefreshCw: icon,
		Pencil: icon,
		Trash2: icon,
		ShieldAlert: icon,
		ChevronLeft: icon,
		ChevronRight: icon,
		ChevronDownIcon: icon,
		Terminal: icon,
	};
});

// Mock useProviders to return empty providers list
vi.mock("@/composables/useProviders", () => ({
	useProviders: () => ({
		providers: ref([]),
		fetch: vi.fn(),
	}),
}));

vi.mock("@/composables/useAvailableModels", () => ({
	useAvailableModels: () => ({
		modelsByProvider: ref([]),
		groups: ref([]),
		loading: ref(false),
		error: ref(null),
		fetched: ref(false),
		fetch: vi.fn(),
		fetchProviders: vi.fn(),
	}),
}));

// Mock useApiKeys with controlled state
const mockApiKeys = ref<ApiKeyRecordResponse[]>([]);
const mockTotal = ref(0);
const mockLoading = ref(false);
const mockError = ref<string | null>(null);

const mockCreate = vi
	.fn()
	.mockResolvedValue({ key: {}, plaintextKey: "test-key" });
const mockUpdate = vi.fn().mockResolvedValue({});
const mockRevoke = vi.fn().mockResolvedValue(true);
const mockRotate = vi.fn().mockResolvedValue({
	key: { id: "rotated", keyPrefix: "new_key" },
	plaintextKey: "new_raw_key",
});

vi.mock("@/composables/useApiKeys", () => ({
	useApiKeys: () => ({
		apiKeys: mockApiKeys,
		loading: mockLoading,
		error: mockError,
		total: mockTotal,
		limit: ref(20),
		offset: ref(0),
		fetch: vi.fn(),
		create: mockCreate,
		update: mockUpdate,
		revoke: mockRevoke,
		rotate: mockRotate,
		nextPage: vi.fn(),
		prevPage: vi.fn(),
	}),
}));

const i18n = createI18n({ legacy: false, locale: "en", messages: { en } });

const router = createRouter({
	history: createMemoryHistory(),
	routes: [
		{ path: "/", name: "Home", component: { template: "<div/>" } },
		{ path: "/api-keys", name: "API Keys", component: ApiKeysView },
		{ path: "/api-keys/new", name: "API Keys Create", component: ApiKeysView },
	],
});

function makeWrapper() {
	const pinia = createPinia();
	setActivePinia(pinia);
	return mount(ApiKeysView, {
		global: { plugins: [pinia, router, i18n] },
	});
}

function createApiKey(overrides = {}) {
	return {
		id: "key-1",
		label: "test-key",
		keyPrefix: "rook_abc",
		scopes: ["chat:read"],
		tier: "free",
		isActive: true,
		revokedAt: null,
		expiresAt: null,
		createdAt: "2024-01-01T00:00:00Z",
		lastUsedAt: null,
		allowedModels: [],
		allowedProviders: [],
		spendingBudget: null,
		...overrides,
	};
}

beforeEach(() => {
	vi.clearAllMocks();
	mockApiKeys.value = [];
	mockTotal.value = 0;
	mockLoading.value = false;
	mockError.value = null;
	mockCreate.mockResolvedValue({ key: {}, plaintextKey: "test-key" });
	mockUpdate.mockResolvedValue({});
	mockRevoke.mockResolvedValue(true);
	mockRotate.mockResolvedValue({
		key: { id: "rotated", keyPrefix: "new_key" },
		plaintextKey: "new_raw_key",
	});
});

describe("ApiKeysView", () => {
	describe("Create modal — default state", () => {
		it("opens the modal with scopes pre-checked (all except admin)", async () => {
			const wrapper = makeWrapper();
			// Click the "Create API Key" button (first button in the page)
			const createButton = wrapper
				.findAll("button")
				.find((b) => b.text().includes("Create API Key"));
			expect(createButton, "create button should exist").toBeDefined();
			await createButton?.trigger("click");
			await wrapper.vm.$nextTick();

			// chat:read, chat:write, providers:read, providers:write → 4 checkboxes checked
			const chatRead = wrapper.find<HTMLInputElement>(
				'[data-testid="scope-checkbox-chat-read"]',
			);
			const chatWrite = wrapper.find<HTMLInputElement>(
				'[data-testid="scope-checkbox-chat-write"]',
			);
			const providersRead = wrapper.find<HTMLInputElement>(
				'[data-testid="scope-checkbox-providers-read"]',
			);
			const providersWrite = wrapper.find<HTMLInputElement>(
				'[data-testid="scope-checkbox-providers-write"]',
			);
			const admin = wrapper.find<HTMLInputElement>(
				'[data-testid="scope-checkbox-admin"]',
			);

			expect(chatRead.exists()).toBe(true);
			expect(chatRead.element.checked).toBe(true);
			expect(chatWrite.element.checked).toBe(true);
			expect(providersRead.element.checked).toBe(true);
			expect(providersWrite.element.checked).toBe(true);
			expect(admin.exists()).toBe(true);
			expect(admin.element.checked).toBe(false);
		});

		it("does not render the legacy free-text input for allowed models", async () => {
			const wrapper = makeWrapper();
			const createButton = wrapper
				.findAll("button")
				.find((b) => b.text().includes("Create API Key"));
			await createButton?.trigger("click");
			await wrapper.vm.$nextTick();

			// The legacy form had inputs with id="create-allowed-models" or "edit-allowed-models".
			// The new form has no such input.
			expect(wrapper.find("input#create-allowed-models").exists()).toBe(false);
			expect(wrapper.find("input#edit-allowed-models").exists()).toBe(false);
		});

		it('renders helper text "Leave empty to allow all models" in the create form', async () => {
			const wrapper = makeWrapper();
			const createButton = wrapper
				.findAll("button")
				.find((b) => b.text().includes("Create API Key"));
			await createButton?.trigger("click");
			await wrapper.vm.$nextTick();

			expect(wrapper.text()).toContain("Leave empty to allow all models");
			expect(wrapper.text()).toContain("Leave empty to allow all providers");
		});
	});

	describe("Edit modal", () => {
		it("pre-populates the form state with the existing key scopes and tier", async () => {
			mockApiKeys.value = [
				createApiKey({
					scopes: ["chat:read", "providers:read"],
					tier: "pro",
				}),
			];
			mockTotal.value = 1;

			const wrapper = makeWrapper();
			await wrapper.vm.$nextTick();

			// Open the edit modal by calling openEditModal directly.
			const vm = wrapper.vm as unknown as {
				openEditModal: (key: unknown) => void;
				editForm: {
					label: string;
					scopes: string[];
					tier: string;
					spendingBudgetEnabled: boolean;
					spendingBudgetAmountUsd: string;
				};
			};
			vm.openEditModal(mockApiKeys.value[0]);
			await wrapper.vm.$nextTick();

			// Verify the editForm state directly — this is what the shared
			// form receives via v-model. (We don't query the rendered DOM
			// because both the create and edit modals render simultaneously,
			// and the form-component tests already cover the rendering.)
			expect(vm.editForm.scopes).toEqual(["chat:read", "providers:read"]);
			expect(vm.editForm.tier).toBe("pro");
			expect(vm.editForm.label).toBe("test-key");
			expect(vm.editForm.spendingBudgetEnabled).toBe(false);
			expect(vm.editForm.spendingBudgetAmountUsd).toBe("");
		});
	});

	describe("Spending budget", () => {
		type BudgetVm = {
			createForm: {
				label: string;
				spendingBudgetEnabled: boolean;
				spendingBudgetAmountUsd: string;
				spendingBudgetRequestLimitUsd: string;
				spendingBudgetWindow: "daily" | "monthly";
			};
			editForm: {
				label: string;
				spendingBudgetEnabled: boolean;
				spendingBudgetAmountUsd: string;
				spendingBudgetRequestLimitUsd: string;
				spendingBudgetWindow: "daily" | "monthly";
			};
			openEditModal: (key: unknown) => void;
		};

		it("sends the configured budget as exact micro-USD", async () => {
			const wrapper = makeWrapper();
			const vm = wrapper.vm as unknown as BudgetVm;

			vm.createForm = {
				...vm.createForm,
				label: "budget-key",
				spendingBudgetEnabled: true,
				spendingBudgetAmountUsd: "12.340001",
				spendingBudgetRequestLimitUsd: "0.5",
				spendingBudgetWindow: "monthly",
			};
			await wrapper.vm.$nextTick();

			await wrapper.find("form").trigger("submit");
			await flushPromises();

			expect(mockCreate).toHaveBeenCalledTimes(1);
			expect(mockCreate.mock.calls[0][0]).toMatchObject({
				label: "budget-key",
				spendingBudget: {
					amountMicrosUsd: 12_340_001,
					requestLimitMicrosUsd: 500_000,
					window: "monthly",
				},
			});
		});

		it("blocks creation when the per-request limit exceeds the total budget", async () => {
			const wrapper = makeWrapper();
			const vm = wrapper.vm as unknown as BudgetVm;

			vm.createForm = {
				...vm.createForm,
				label: "budget-key",
				spendingBudgetEnabled: true,
				spendingBudgetAmountUsd: "10",
				spendingBudgetRequestLimitUsd: "20",
			};
			await wrapper.vm.$nextTick();

			await wrapper.find("form").trigger("submit");
			await flushPromises();

			expect(mockCreate).not.toHaveBeenCalled();
			expect(wrapper.text()).toContain(
				"The per-request limit must not exceed the total budget",
			);
		});

		it.each([null, undefined])(
			"keeps an absent budget disabled (%s)",
			async (spendingBudget) => {
				const wrapper = makeWrapper();
				const vm = wrapper.vm as unknown as BudgetVm;
				vm.openEditModal(createApiKey({ spendingBudget }));
				expect(vm.editForm.spendingBudgetEnabled).toBe(false);
				vm.editForm.label = "renamed";
				await wrapper.vm.$nextTick();
				await wrapper.findAll("form").at(-1)?.trigger("submit");
				await flushPromises();
				expect(mockUpdate).toHaveBeenCalledWith(
					"key-1",
					expect.objectContaining({ label: "renamed" }),
				);
				expect(mockUpdate.mock.calls[0][1]).not.toHaveProperty(
					"spendingBudget",
				);
			},
		);

		it("omits an untouched budget even when the server amount exceeds JS safe integers", async () => {
			const wrapper = makeWrapper();
			const vm = wrapper.vm as unknown as BudgetVm;
			vm.openEditModal(
				createApiKey({
					spendingBudget: {
						amountMicrosUsd: Number.MAX_SAFE_INTEGER + 2,
						requestLimitMicrosUsd: 500_000,
						window: "daily",
					},
				}),
			);
			vm.editForm.label = "renamed";
			await wrapper.vm.$nextTick();
			await wrapper.findAll("form").at(-1)?.trigger("submit");
			await flushPromises();
			expect(mockUpdate).toHaveBeenCalledWith(
				"key-1",
				expect.objectContaining({ label: "renamed" }),
			);
			expect(mockUpdate.mock.calls[0][1]).not.toHaveProperty("spendingBudget");
		});

		it.each([
			{ spendingBudgetEnabled: true },
			{ spendingBudgetAmountUsd: "10.000001" },
			{ spendingBudgetRequestLimitUsd: "0.250001" },
			{ spendingBudgetWindow: "monthly" as const },
		])("sends an intentionally edited budget: %o", async (change) => {
			const wrapper = makeWrapper();
			const vm = wrapper.vm as unknown as BudgetVm;
			vm.openEditModal(
				createApiKey({
					spendingBudget: {
						amountMicrosUsd: 5_000_000,
						requestLimitMicrosUsd: 500_000,
						window: "daily",
					},
				}),
			);
			// Start disabled for the enable case.
			if ("spendingBudgetEnabled" in change) {
				vm.openEditModal(createApiKey());
				Object.assign(vm.editForm, {
					spendingBudgetAmountUsd: "5",
					spendingBudgetRequestLimitUsd: "0.5",
				});
			}
			Object.assign(vm.editForm, change);
			await wrapper.vm.$nextTick();
			await wrapper.findAll("form").at(-1)?.trigger("submit");
			await flushPromises();
			expect(mockUpdate.mock.calls[0][1].spendingBudget).toEqual({
				amountMicrosUsd:
					"spendingBudgetAmountUsd" in change ? 10_000_001 : 5_000_000,
				requestLimitMicrosUsd:
					"spendingBudgetRequestLimitUsd" in change ? 250_001 : 500_000,
				window: "spendingBudgetWindow" in change ? "monthly" : "daily",
			});
		});

		it.each([
			{ spendingBudgetAmountUsd: "invalid" },
			{ spendingBudgetRequestLimitUsd: "6" },
		])("validates an intentionally edited budget: %o", async (change) => {
			const wrapper = makeWrapper();
			const vm = wrapper.vm as unknown as BudgetVm;
			vm.openEditModal(
				createApiKey({
					spendingBudget: {
						amountMicrosUsd: 5_000_000,
						requestLimitMicrosUsd: 500_000,
						window: "daily",
					},
				}),
			);
			Object.assign(vm.editForm, change);
			await wrapper.vm.$nextTick();
			await wrapper.findAll("form").at(-1)?.trigger("submit");
			await flushPromises();
			expect(mockUpdate).not.toHaveBeenCalled();
			expect(wrapper.text()).toContain(
				"The per-request limit must not exceed the total budget",
			);
		});

		it("clears the budget when the operator disables it on an existing key", async () => {
			mockApiKeys.value = [
				createApiKey({
					spendingBudget: {
						amountMicrosUsd: 5_000_000,
						requestLimitMicrosUsd: 500_000,
						window: "daily",
					},
				}),
			];
			mockTotal.value = 1;

			const wrapper = makeWrapper();
			await wrapper.vm.$nextTick();

			const vm = wrapper.vm as unknown as BudgetVm;
			vm.openEditModal(mockApiKeys.value[0]);
			await wrapper.vm.$nextTick();

			expect(vm.editForm.spendingBudgetEnabled).toBe(true);
			expect(vm.editForm.spendingBudgetAmountUsd).toBe("5");

			vm.editForm.spendingBudgetEnabled = false;
			await wrapper.vm.$nextTick();

			const forms = wrapper.findAll("form");
			await forms[forms.length - 1].trigger("submit");
			await flushPromises();

			expect(mockUpdate).toHaveBeenCalledTimes(1);
			expect(mockUpdate.mock.calls[0][1]).toMatchObject({
				spendingBudget: null,
			});
		});
	});

	describe("Restriction badges", () => {
		it("shows Unrestricted badge when both allowedModels and allowedProviders are empty", async () => {
			mockApiKeys.value = [
				createApiKey({ allowedModels: [], allowedProviders: [] }),
			];
			mockTotal.value = 1;

			const wrapper = makeWrapper();
			await wrapper.vm.$nextTick();

			expect(wrapper.text()).toContain("unrestricted");
		});

		it("shows Restricted badge when allowedModels is non-empty", async () => {
			mockApiKeys.value = [
				createApiKey({ allowedModels: ["gpt-4"], allowedProviders: [] }),
			];
			mockTotal.value = 1;

			const wrapper = makeWrapper();
			await wrapper.vm.$nextTick();

			expect(wrapper.text()).toContain("restricted");
		});

		it("shows Restricted badge when allowedProviders is non-empty", async () => {
			mockApiKeys.value = [
				createApiKey({
					allowedModels: [],
					allowedProviders: ["provider-openai"],
				}),
			];
			mockTotal.value = 1;

			const wrapper = makeWrapper();
			await wrapper.vm.$nextTick();

			expect(wrapper.text()).toContain("restricted");
		});
	});

	describe("Rotate button and dialog", () => {
		it("shows rotate button in actions column for active keys", async () => {
			mockApiKeys.value = [createApiKey()];
			mockTotal.value = 1;

			const wrapper = makeWrapper();
			await wrapper.vm.$nextTick();

			const buttons = wrapper.findAll("button");
			expect(buttons.length).toBeGreaterThanOrEqual(3);
		});

		it("opens confirmation dialog when rotate button is clicked", async () => {
			mockApiKeys.value = [createApiKey()];
			mockTotal.value = 1;

			const wrapper = makeWrapper();
			await wrapper.vm.$nextTick();

			const buttons = wrapper.findAll("button");
			await buttons.at(2)?.trigger("click");
			await wrapper.vm.$nextTick();

			expect(wrapper.text()).toContain("Rotate API Key");
		});

		it("keeps the rotated key visible until the user closes the dialog", async () => {
			mockApiKeys.value = [createApiKey()];
			mockTotal.value = 1;

			const wrapper = makeWrapper();
			await wrapper.vm.$nextTick();
			await wrapper.get("tbody tr").findAll("button")[1]?.trigger("click");

			const rotateDialog =
				wrapper
					.findAllComponents(Dialog)
					.find((dialog) => dialog.text().includes("Rotate API Key")) ??
				wrapper.findComponent(Dialog);
			const submitButton = rotateDialog
				.findAll("button")
				.find((button) => button.text() === "Rotate Key");
			await submitButton?.trigger("click");
			await flushPromises();

			expect(mockRotate).toHaveBeenCalledWith("key-1");
			expect(rotateDialog.props("open")).toBe(true);
			expect(rotateDialog.text()).toContain("new_raw_key");
		});
	});

	describe("Validation", () => {
		it("requires at least one scope when all are unchecked", async () => {
			const wrapper = makeWrapper();
			const createButton = wrapper
				.findAll("button")
				.find((b) => b.text().includes("Create API Key"));
			await createButton?.trigger("click");
			await wrapper.vm.$nextTick();

			// Set a valid label so we get past the first validation gate.
			const vm = wrapper.vm as unknown as { createForm: { label: string } };
			vm.createForm.label = "valid-label";
			await wrapper.vm.$nextTick();

			// Uncheck the default-checked scopes so we end up with no scopes selected
			const chatRead = wrapper.find<HTMLInputElement>(
				'[data-testid="scope-checkbox-chat-read"]',
			);
			const chatWrite = wrapper.find<HTMLInputElement>(
				'[data-testid="scope-checkbox-chat-write"]',
			);
			const providersRead = wrapper.find<HTMLInputElement>(
				'[data-testid="scope-checkbox-providers-read"]',
			);
			const providersWrite = wrapper.find<HTMLInputElement>(
				'[data-testid="scope-checkbox-providers-write"]',
			);

			await chatRead.setValue(false);
			await wrapper.vm.$nextTick();
			await chatWrite.setValue(false);
			await wrapper.vm.$nextTick();
			await providersRead.setValue(false);
			await wrapper.vm.$nextTick();
			await providersWrite.setValue(false);
			await wrapper.vm.$nextTick();

			// Submit the form (form submit, not button click — the stub button
			// doesn't fire native form submit on click).
			const form = wrapper.find("form");
			await form.trigger("submit");
			await wrapper.vm.$nextTick();

			// The error block should appear with the validation message
			const errorBlock = wrapper.find('[data-testid="api-key-form-error"]');
			expect(errorBlock.exists()).toBe(true);
			expect(wrapper.text()).toContain("At least one scope is required");
		});
	});

	describe("Error states", () => {
		it("renders the rotate error when rotation fails", async () => {
			mockApiKeys.value = [createApiKey()];
			mockTotal.value = 1;
			mockRotate.mockImplementationOnce(async () => {
				mockError.value = "Rotate unavailable";
				return null;
			});

			const wrapper = makeWrapper();
			await wrapper.get("tbody tr").findAll("button")[1]?.trigger("click");

			const rotateDialog =
				wrapper
					.findAllComponents(Dialog)
					.find((dialog) => dialog.text().includes("Rotate API Key")) ??
				wrapper.findComponent(Dialog);
			expect(rotateDialog.props("open")).toBe(true);
			expect(rotateDialog.text()).not.toContain("Rotate unavailable");

			const submitButton =
				rotateDialog
					.findAll("button")
					.find((button) => button.text() === "Rotate Key") ??
				rotateDialog.find("button");
			await submitButton.trigger("click");
			await flushPromises();

			expect(mockRotate).toHaveBeenCalledWith("key-1");
			expect(rotateDialog.text()).toContain("Rotate unavailable");
		});
	});

	describe("Empty state", () => {
		it("renders the empty-state message when there are no API keys", () => {
			mockApiKeys.value = [];
			mockTotal.value = 0;
			mockLoading.value = false;
			mockError.value = null;
			const wrapper = makeWrapper();

			expect(wrapper.text()).toContain(en.apiKeys.empty);
		});
	});

	describe("Create route and Inertia initialOpenCreateModal", () => {
		it("opens the create dialog on load for /api-keys/new and resets URL to /api-keys on close", async () => {
			await router.push("/api-keys/new");
			await router.isReady();

			const wrapper = makeWrapper();
			await flushPromises();

			const createDialog = wrapper
				.findAllComponents(Dialog)
				.find((dialog) => dialog.text().includes("Create API Key"));
			expect(createDialog?.props("open")).toBe(true);

			// Close via Cancel button inside ApiKeyForm
			const cancelButton = createDialog
				?.findAll("button")
				.find((button) => button.text() === "Cancel");
			expect(cancelButton).toBeDefined();
			await cancelButton?.trigger("click");
			await flushPromises();

			expect(createDialog?.props("open")).toBe(false);
			expect(router.currentRoute.value.path).toBe("/api-keys");
		});

		it("opens the create dialog when navigating from /api-keys to /api-keys/new", async () => {
			await router.push("/api-keys");
			await router.isReady();

			const wrapper = makeWrapper();
			await flushPromises();

			const createDialog = wrapper
				.findAllComponents(Dialog)
				.find((dialog) => dialog.text().includes("Create API Key"));
			expect(createDialog?.props("open")).toBe(false);

			await router.push("/api-keys/new");
			await flushPromises();

			expect(createDialog?.props("open")).toBe(true);
		});

		it("opens the create dialog in Inertia mode when initialOpenCreateModal is true and resets URL on close", async () => {
			window.history.replaceState({}, "", "/dashboard/api-keys/new");
			const pinia = createPinia();
			setActivePinia(pinia);
			const wrapper = mount(ApiKeysView, {
				props: {
					inertiaPage: true,
					initialApiKeys: [],
					initialPagination: { total: 0, limit: 20, offset: 0 },
					initialLoadError: null,
					initialOpenCreateModal: true,
				},
				global: { plugins: [pinia, i18n] },
			});
			await flushPromises();

			const createDialog = wrapper
				.findAllComponents(Dialog)
				.find((dialog) => dialog.text().includes("Create API Key"));
			expect(createDialog?.props("open")).toBe(true);

			const cancelButton = createDialog
				?.findAll("button")
				.find((button) => button.text() === "Cancel");
			await cancelButton?.trigger("click");
			await flushPromises();

			expect(createDialog?.props("open")).toBe(false);
			expect(mockInertiaVisit).toHaveBeenCalledWith("/dashboard/api-keys", {
				replace: true,
				preserveState: true,
				preserveScroll: true,
			});
		});
	});

	describe("Row action button accessibility", () => {
		it("exposes localized aria-labels with the key name and hides decorative icons", async () => {
			mockApiKeys.value = [
				{
					id: "key-a11y",
					label: "Production Agent",
					keyPrefix: "rk_live_1234",
					scopes: ["chat:read"],
					tier: "pro",
					isActive: true,
					revokedAt: null,
					createdAt: "2025-01-01T00:00:00Z",
					lastUsedAt: null,
					expiresAt: null,
					allowedModels: [],
					allowedProviders: [],
					spendingBudget: null,
				},
			];
			mockTotal.value = 1;

			const wrapper = makeWrapper();
			await flushPromises();

			const editButton = wrapper.find(
				'button[aria-label="Edit Production Agent"]',
			);
			const rotateButton = wrapper.find(
				'button[aria-label="Rotate Production Agent"]',
			);
			const revokeButton = wrapper.find(
				'button[aria-label="Revoke Production Agent"]',
			);

			expect(editButton.exists()).toBe(true);
			expect(rotateButton.exists()).toBe(true);
			expect(revokeButton.exists()).toBe(true);

			expect(editButton.find("span").attributes("aria-hidden")).toBe("true");
			expect(rotateButton.find("span").attributes("aria-hidden")).toBe("true");
			expect(revokeButton.find("span").attributes("aria-hidden")).toBe("true");
		});

		it("renders revoke and rotate dialog errors inside role=alert elements", async () => {
			mockApiKeys.value = [
				{
					id: "key-err",
					label: "Error Test Key",
					keyPrefix: "rk_live_err1",
					scopes: ["chat:read"],
					tier: "pro",
					isActive: true,
					revokedAt: null,
					createdAt: "2025-01-01T00:00:00Z",
					lastUsedAt: null,
					expiresAt: null,
					allowedModels: [],
					allowedProviders: [],
					spendingBudget: null,
				},
			];
			mockTotal.value = 1;
			mockRevoke.mockResolvedValueOnce(false);
			mockRotate.mockResolvedValueOnce(null);

			const wrapper = makeWrapper();
			await flushPromises();

			await wrapper
				.get('button[aria-label="Revoke Error Test Key"]')
				.trigger("click");
			await flushPromises();
			const revokeConfirmBtn = wrapper
				.findAll("button")
				.find((btn) => btn.text().trim() === "Revoke Key");
			await revokeConfirmBtn?.trigger("click");
			await flushPromises();

			expect(wrapper.get('[role="alert"]').text()).toContain(
				"Failed to revoke API key",
			);

			await wrapper
				.get('button[aria-label="Rotate Error Test Key"]')
				.trigger("click");
			await flushPromises();
			const rotateConfirmBtn = wrapper
				.findAll("button")
				.find((btn) => btn.text().trim() === "Rotate Key");
			await rotateConfirmBtn?.trigger("click");
			await flushPromises();

			const alerts = wrapper.findAll('[role="alert"]');
			expect(
				alerts.some((node) => node.text().includes("Failed to rotate API key")),
			).toBe(true);
		});
	});
});

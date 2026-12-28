import { mount } from "@vue/test-utils";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createI18n } from "vue-i18n";
import en from "@/locales/en.json";
import NavUser from "./NavUser.vue";

const mockInertiaVisit = vi.fn();
const mockInertiaPost = vi.fn();
const mockRouterPush = vi.fn();
const mockLogout = vi.fn();

vi.mock("@inertiajs/vue3", () => ({
	router: {
		visit: (...args: unknown[]) => mockInertiaVisit(...args),
		post: (...args: unknown[]) => mockInertiaPost(...args),
	},
}));

vi.mock("vue-router", () => ({
	useRouter: () => ({
		push: (...args: unknown[]) => mockRouterPush(...args),
	}),
}));

vi.mock("@/stores/auth", () => ({
	useAuthStore: () => ({
		currentUser: {
			displayName: "Rook Admin",
			email: "admin@rook.local",
		},
		logout: mockLogout,
	}),
}));

vi.mock("@/components/ui/sidebar", () => {
	const passthrough = { template: "<div><slot /></div>" };
	return {
		SidebarMenu: passthrough,
		SidebarMenuButton: passthrough,
		SidebarMenuItem: passthrough,
		useSidebar: () => ({ isMobile: false }),
	};
});

vi.mock("@/components/ui/dropdown-menu", () => {
	const passthrough = { template: "<div><slot /></div>" };
	const item = {
		template:
			'<button type="button" data-testid="dropdown-item"><slot /></button>',
	};
	return {
		DropdownMenu: passthrough,
		DropdownMenuContent: passthrough,
		DropdownMenuItem: item,
		DropdownMenuLabel: passthrough,
		DropdownMenuSeparator: { template: "<hr />" },
		DropdownMenuTrigger: passthrough,
	};
});

describe("NavUser", () => {
	beforeEach(() => {
		mockInertiaVisit.mockReset();
		mockInertiaPost.mockReset();
		mockRouterPush.mockReset();
		mockLogout.mockReset();
	});

	function mountNavUser(inertiaPage: boolean) {
		return mount(NavUser, {
			props: {
				inertiaPage,
				username: "Rook Admin",
			},
			global: {
				plugins: [
					createI18n({
						legacy: false,
						locale: "en",
						messages: { en },
					}),
				],
			},
		});
	}

	it("navigates to /dashboard/settings via Inertia when inertiaPage is true", async () => {
		const wrapper = mountNavUser(true);
		const settingsItem = wrapper
			.findAll('[data-testid="dropdown-item"]')
			.find((item) => item.text().includes("Settings"));

		expect(settingsItem).toBeDefined();
		await settingsItem?.trigger("click");

		expect(mockInertiaVisit).toHaveBeenCalledWith("/dashboard/settings");
		expect(mockRouterPush).not.toHaveBeenCalled();
	});

	it("navigates to the Settings route via vue-router in SPA mode", async () => {
		const wrapper = mountNavUser(false);
		const settingsItem = wrapper
			.findAll('[data-testid="dropdown-item"]')
			.find((item) => item.text().includes("Settings"));

		expect(settingsItem).toBeDefined();
		await settingsItem?.trigger("click");

		expect(mockRouterPush).toHaveBeenCalledWith({ name: "Settings" });
		expect(mockInertiaVisit).not.toHaveBeenCalled();
	});
});

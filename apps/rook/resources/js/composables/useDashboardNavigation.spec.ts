import { mount } from "@vue/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent } from "vue";
import { createMemoryHistory, createRouter } from "vue-router";
import {
	browserNavigation,
	buildDashboardUrl,
	isSpaOnlyDashboardPath,
	useDashboardNavigation,
} from "@/composables/useDashboardNavigation";

const mockInertiaVisit = vi.fn();

vi.mock("@inertiajs/vue3", () => ({
	router: {
		visit: (...args: unknown[]) => mockInertiaVisit(...args),
	},
}));

describe("useDashboardNavigation", () => {
	let assignSpy: ReturnType<typeof vi.spyOn>;

	beforeEach(() => {
		mockInertiaVisit.mockReset();
		assignSpy = vi
			.spyOn(browserNavigation, "assign")
			.mockImplementation(() => {});
	});

	afterEach(() => {
		assignSpy.mockRestore();
	});

	describe("buildDashboardUrl", () => {
		it("normalizes dashboard paths and merges query parameters", () => {
			expect(buildDashboardUrl("/")).toBe("/dashboard/");
			expect(buildDashboardUrl("/providers/openai-compatible")).toBe(
				"/dashboard/providers/openai-compatible",
			);
			expect(
				buildDashboardUrl("/playground", {
					apiKeyId: "key-123",
					model: "openai/gpt-4o-mini",
				}),
			).toBe(
				"/dashboard/playground?apiKeyId=key-123&model=openai%2Fgpt-4o-mini",
			);
			expect(
				buildDashboardUrl("/dashboard/playground?model=rook%2Ffast", {
					apiKeyId: "key-456",
				}),
			).toBe("/dashboard/playground?model=rook%2Ffast&apiKeyId=key-456");
		});
	});

	describe("isSpaOnlyDashboardPath", () => {
		it("identifies SPA-only routes vs Inertia-backed routes", () => {
			expect(isSpaOnlyDashboardPath("/playground")).toBe(true);
			expect(isSpaOnlyDashboardPath("/dashboard/playground?apiKeyId=1")).toBe(
				true,
			);
			expect(isSpaOnlyDashboardPath("/combos")).toBe(true);
			expect(isSpaOnlyDashboardPath("/resilience")).toBe(true);
			expect(isSpaOnlyDashboardPath("/providers")).toBe(false);
			expect(isSpaOnlyDashboardPath("/providers/openai-compatible")).toBe(
				false,
			);
			expect(isSpaOnlyDashboardPath("/api-keys")).toBe(false);
			expect(isSpaOnlyDashboardPath("/")).toBe(false);
		});
	});

	it("uses vue-router push when vue-router is installed (SPA mode)", async () => {
		const router = createRouter({
			history: createMemoryHistory(),
			routes: [
				{ path: "/", name: "Home", component: { template: "<div />" } },
				{
					path: "/playground",
					name: "Playground",
					component: { template: "<div />" },
				},
				{
					path: "/providers/:providerKind",
					name: "Provider Details",
					component: { template: "<div />" },
				},
			],
		});
		const pushSpy = vi.spyOn(router, "push");

		let nav!: ReturnType<typeof useDashboardNavigation>;
		const Harness = defineComponent({
			setup() {
				nav = useDashboardNavigation();
				return () => null;
			},
		});

		mount(Harness, { global: { plugins: [router] } });

		expect(nav.hasVueRouter).toBe(true);

		await nav.navigate({
			name: "Playground",
			path: "/playground",
			query: { apiKeyId: "key-1", model: "openai/gpt-4o" },
		});
		expect(pushSpy).toHaveBeenCalledWith({
			name: "Playground",
			query: { apiKeyId: "key-1", model: "openai/gpt-4o" },
		});

		await nav.navigate("/providers/openai-compatible");
		expect(pushSpy).toHaveBeenCalledWith("/providers/openai-compatible");
		expect(mockInertiaVisit).not.toHaveBeenCalled();
		expect(assignSpy).not.toHaveBeenCalled();
	});

	it("uses window.location.assign for SPA-only routes and inertiaRouter.visit for Inertia routes when vue-router is not installed", async () => {
		const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
		let nav!: ReturnType<typeof useDashboardNavigation>;
		const Harness = defineComponent({
			setup() {
				nav = useDashboardNavigation();
				return () => null;
			},
		});

		mount(Harness);

		expect(nav.hasVueRouter).toBe(false);
		expect(warnSpy).not.toHaveBeenCalled();

		await nav.navigate({
			name: "Playground",
			path: "/playground",
			query: { apiKeyId: "key-99", model: "rook/fast" },
		});
		expect(assignSpy).toHaveBeenCalledWith(
			"/dashboard/playground?apiKeyId=key-99&model=rook%2Ffast",
		);
		expect(mockInertiaVisit).not.toHaveBeenCalled();

		await nav.navigate("/providers/openai-compatible");
		expect(mockInertiaVisit).toHaveBeenCalledWith(
			"/dashboard/providers/openai-compatible",
		);

		warnSpy.mockRestore();
	});
});

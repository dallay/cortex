import { describe, expect, it } from "vitest";
import { navigationConfig } from "@/config/navigation";

describe("dashboard navigation", () => {
	it("exposes the free-model catalog", () => {
		expect(navigationConfig.main).toContainEqual({
			titleKey: "nav.freeModels",
			url: "/free-models",
			icon: "ListOrdered",
		});
	});
});

/**
 * Router-agnostic dashboard navigation helper.
 *
 * Rook runs in two frontend runtime modes:
 * - SPA mode (`vue-router` installed): programmatic navigation uses `router.push`.
 * - Inertia mode (`vue-router` omitted): programmatic navigation uses
 *   `inertiaRouter.visit` for Inertia-backed routes and `window.location.assign`
 *   for SPA-only routes (those marked `fullPage: true` in `navigationConfig.main`).
 */
import { router as inertiaRouter } from "@inertiajs/vue3";
import { inject } from "vue";
import type { LocationQueryRaw, Router } from "vue-router";
import * as vueRouter from "vue-router";
import { navigationConfig } from "@/config/navigation";

export type DashboardQueryValue = string | number | boolean | null | undefined;
export type DashboardQuery = Record<string, DashboardQueryValue>;

export interface DashboardNavigateTarget {
	/** Dashboard-relative path, e.g. "/playground" or "/providers/openai-compatible". */
	path: string;
	/** Optional vue-router route name used when vue-router is installed. */
	name?: string;
	/** Optional query parameters preserved across SPA and full-page transitions. */
	query?: DashboardQuery;
	/**
	 * Explicit override for Inertia mode. When omitted, inferred from whether
	 * the target path belongs to an SPA-only route in `navigationConfig.main`.
	 */
	fullPage?: boolean;
}

export const browserNavigation = {
	assign(url: string): void {
		window.location.assign(url);
	},
};

const SPA_ONLY_PREFIXES = new Set<string>(
	navigationConfig.main.filter((item) => item.fullPage).map((item) => item.url),
);

function stripDashboardPrefix(rawPath: string): string {
	if (rawPath === "/dashboard" || rawPath === "/dashboard/") {
		return "/";
	}
	if (rawPath.startsWith("/dashboard/")) {
		return rawPath.slice("/dashboard".length);
	}
	return rawPath.startsWith("/") ? rawPath : `/${rawPath}`;
}

function splitPathAndQuery(rawPath: string): {
	pathname: string;
	searchParams: URLSearchParams;
} {
	const [beforeHash = ""] = rawPath.split("#");
	const queryIndex = beforeHash.indexOf("?");
	if (queryIndex === -1) {
		return {
			pathname: beforeHash,
			searchParams: new URLSearchParams(),
		};
	}
	return {
		pathname: beforeHash.slice(0, queryIndex),
		searchParams: new URLSearchParams(beforeHash.slice(queryIndex + 1)),
	};
}

export function isSpaOnlyDashboardPath(path: string): boolean {
	const { pathname } = splitPathAndQuery(stripDashboardPrefix(path));
	const normalized = pathname.replace(/\/+$/, "") || "/";
	for (const prefix of SPA_ONLY_PREFIXES) {
		if (normalized === prefix || normalized.startsWith(`${prefix}/`)) {
			return true;
		}
	}
	return false;
}

export function buildDashboardUrl(
	path: string,
	query?: DashboardQuery,
): string {
	const { pathname, searchParams } = splitPathAndQuery(
		stripDashboardPrefix(path),
	);
	const normalizedPath =
		pathname === "/" || pathname === ""
			? "/dashboard/"
			: `/dashboard${pathname}`;

	if (query) {
		for (const [key, value] of Object.entries(query)) {
			if (value !== undefined && value !== null && String(value) !== "") {
				searchParams.set(key, String(value));
			}
		}
	}

	const serialized = searchParams.toString();
	return serialized ? `${normalizedPath}?${serialized}` : normalizedPath;
}

function buildRouterQuery(
	searchParams: URLSearchParams,
	query?: DashboardQuery,
): LocationQueryRaw | undefined {
	const merged: Record<string, string> = {};
	for (const [key, value] of searchParams.entries()) {
		merged[key] = value;
	}
	if (query) {
		for (const [key, value] of Object.entries(query)) {
			if (value !== undefined && value !== null && String(value) !== "") {
				merged[key] = String(value);
			}
		}
	}
	return Object.keys(merged).length > 0 ? merged : undefined;
}

function getInstalledRouter(): Router | null {
	if ("routerKey" in vueRouter && vueRouter.routerKey) {
		return inject<Router | null>(vueRouter.routerKey, null);
	}
	if (typeof vueRouter.useRouter === "function") {
		try {
			return vueRouter.useRouter() ?? null;
		} catch {
			return null;
		}
	}
	return null;
}

export function useDashboardNavigation() {
	const router = getInstalledRouter();

	async function navigate(
		target: string | DashboardNavigateTarget,
	): Promise<void> {
		const normalized: DashboardNavigateTarget =
			typeof target === "string" ? { path: target } : target;

		if (router) {
			const { pathname, searchParams } = splitPathAndQuery(
				stripDashboardPrefix(normalized.path),
			);
			const mergedQuery = buildRouterQuery(searchParams, normalized.query);

			if (normalized.name) {
				await router.push({
					name: normalized.name,
					...(mergedQuery ? { query: mergedQuery } : {}),
				});
				return;
			}

			if (mergedQuery) {
				await router.push({ path: pathname, query: mergedQuery });
				return;
			}

			await router.push(pathname);
			return;
		}

		const url = buildDashboardUrl(normalized.path, normalized.query);
		const shouldUseFullPage =
			normalized.fullPage ?? isSpaOnlyDashboardPath(normalized.path);

		if (shouldUseFullPage) {
			browserNavigation.assign(url);
			return;
		}

		inertiaRouter.visit(url);
	}

	return {
		hasVueRouter: router !== null,
		navigate,
	};
}

/**
 * Base URL composable for the API endpoints page.
 *
 * Auto-detects from window.location.origin and allows override via localStorage.
 * Override is useful when:
 * - Running behind a reverse proxy with different external URL
 * - Using a custom domain for the API
 */
import { computed, ref } from "vue";

const STORAGE_KEY = "rook-api-base-url";

/**
 * `localStorage` is missing in non-browser runtimes (SSR, workers, tests).
 * The cast keeps the "may be absent" contract explicit for the type checker.
 */
function getLocalStorage(): Storage | undefined {
	return globalThis.localStorage as Storage | undefined;
}

function getStoredOverride(): string | null {
	const storage = getLocalStorage();
	if (storage === undefined) return null;
	return storage.getItem(STORAGE_KEY);
}

function storeOverride(url: string | null): void {
	const storage = getLocalStorage();
	if (storage === undefined) return;
	if (url) {
		storage.setItem(STORAGE_KEY, url);
	} else {
		storage.removeItem(STORAGE_KEY);
	}
}

declare const __ROOK_DEV_API_TARGET__: string | undefined;

export function detectOrigin(
	locationOrigin: string | undefined = globalThis.location?.origin,
	devApiTarget: string | undefined = typeof __ROOK_DEV_API_TARGET__ === "string"
		? __ROOK_DEV_API_TARGET__
		: undefined,
): string {
	if (devApiTarget) {
		return devApiTarget.replace(/\/+$/, "");
	}
	return locationOrigin ?? "http://127.0.0.1:3773";
}

export function useBaseUrl() {
	const override = ref<string | null>(getStoredOverride());
	const detectedOrigin = ref(detectOrigin());

	const baseUrl = computed(() => {
		if (override.value) {
			return override.value;
		}
		return detectedOrigin.value;
	});

	const fullBaseUrl = computed(() => `${baseUrl.value}/v1`);

	const isOverridden = computed(() => !!override.value);

	function setOverride(url: string | null) {
		override.value = url;
		storeOverride(url);
	}

	function clearOverride() {
		setOverride(null);
	}

	return {
		baseUrl,
		fullBaseUrl,
		isOverridden,
		setOverride,
		clearOverride,
	};
}

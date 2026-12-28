/**
 * Runtime settings composable — loads sanitized read-only RookConfig snapshot.
 *
 * Uses Inertia props when supplied (`initialData !== undefined`) and falls back
 * to `GET /api/settings` in SPA mode.
 */
import { getCurrentInstance, onMounted, ref } from "vue";
import { type RuntimeSettingsResponse, useApi } from "@/lib/api";

export function useRuntimeSettings(
	initialData?: RuntimeSettingsResponse | null,
) {
	const api = useApi();
	const data = ref<RuntimeSettingsResponse | null>(initialData ?? null);
	const loading = ref(initialData === undefined);
	const error = ref<string | null>(null);

	async function fetch() {
		loading.value = true;
		error.value = null;
		try {
			data.value = await api.getSettings();
		} catch (e) {
			error.value =
				e instanceof Error ? e.message : "Failed to load runtime settings";
		} finally {
			loading.value = false;
		}
	}

	if (initialData === undefined) {
		if (getCurrentInstance()) {
			onMounted(fetch);
		} else {
			void fetch();
		}
	}

	return {
		data,
		loading,
		error,
		fetch,
	};
}

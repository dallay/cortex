import { ref } from "vue";
import type { UsageCostResponse, UsageSummaryResponse } from "@/lib/api";
import { useApi } from "@/lib/api";

export interface HomeMetricsInitialState {
	apiKeyCount: number | null;
	usage: UsageSummaryResponse | null;
	cost: UsageCostResponse | null;
}

export function useHomeMetrics(initialState?: HomeMetricsInitialState) {
	const api = useApi();
	const apiKeyCount = ref<number | null>(initialState?.apiKeyCount ?? null);
	const usage = ref<UsageSummaryResponse | null>(initialState?.usage ?? null);
	const cost = ref<UsageCostResponse | null>(initialState?.cost ?? null);
	const loading = ref(initialState === undefined);

	async function fetch() {
		loading.value = true;
		try {
			const results = await Promise.allSettled([
				api.getApiKeyCount(),
				api.getUsageSummary({
					start: new Date(Date.now() - 24 * 60 * 60 * 1000).toISOString(),
				}),
				api.getUsageCost({
					start: new Date(Date.now() - 7 * 24 * 60 * 60 * 1000).toISOString(),
				}),
			]);
			apiKeyCount.value =
				results[0].status === "fulfilled" ? results[0].value : null;
			usage.value = results[1].status === "fulfilled" ? results[1].value : null;
			cost.value = results[2].status === "fulfilled" ? results[2].value : null;
		} finally {
			loading.value = false;
		}
	}

	return { apiKeyCount, usage, cost, loading, fetch };
}

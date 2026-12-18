import { computed, ref } from "vue";
import type {
	UsageCostResponse,
	UsageEntryResponse,
	UsageQuery,
	UsageSummaryResponse,
} from "@/lib/api";
import { useApi } from "@/lib/api";

export type UsageAvailability = "available" | "unavailable" | "error";

export interface UsageInitialState {
	entries: UsageEntryResponse[];
	total: number;
	summary: UsageSummaryResponse | null;
	cost: UsageCostResponse | null;
	error: string | null;
	availability: UsageAvailability;
	query: UsageQuery;
}

export function useUsage(initialState?: UsageInitialState) {
	const api = useApi();
	const entries = ref<UsageEntryResponse[]>(initialState?.entries ?? []);
	const total = ref(initialState?.total ?? 0);
	const summary = ref<UsageSummaryResponse | null>(
		initialState?.summary ?? null,
	);
	const cost = ref<UsageCostResponse | null>(initialState?.cost ?? null);
	const loading = ref(initialState === undefined);
	const error = ref<string | null>(initialState?.error ?? null);
	const availability = ref<UsageAvailability>(
		initialState?.availability ?? "available",
	);
	const query = ref<UsageQuery>(
		initialState?.query ?? { offset: 0, limit: 25 },
	);

	const costStatus = computed(() => {
		if (
			!cost.value ||
			cost.value.known_cost_entries + cost.value.unknown_cost_entries === 0
		)
			return "no_data";
		if (cost.value.known_cost_entries === 0) return "unknown";
		if (cost.value.unknown_cost_entries > 0) return "partial";
		return "complete";
	});

	let latestRequest = 0;

	async function fetch(nextQuery: UsageQuery = query.value): Promise<void> {
		const requestId = ++latestRequest;
		query.value = { ...nextQuery };
		loading.value = true;
		error.value = null;
		availability.value = "available";
		try {
			const results = await Promise.all([
				api.getUsage(query.value),
				api.getUsageSummary(query.value),
				api.getUsageCost(query.value),
			]);
			if (requestId !== latestRequest) return;
			entries.value = results[0].entries;
			total.value = results[0].total;
			summary.value = results[1];
			cost.value = results[2];
		} catch (cause) {
			if (requestId !== latestRequest) return;
			const message =
				cause instanceof Error ? cause.message : "Failed to load usage";
			if (message.includes("USAGE_RECORDER_UNAVAILABLE"))
				availability.value = "unavailable";
			else availability.value = "error";
			error.value = message;
		} finally {
			if (requestId === latestRequest) loading.value = false;
		}
	}

	return {
		entries,
		total,
		summary,
		cost,
		costStatus,
		loading,
		error,
		availability,
		query,
		fetch,
	};
}

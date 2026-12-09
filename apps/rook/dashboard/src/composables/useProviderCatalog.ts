/**
 * useProviderCatalog — derived composable that joins the static
 * `PROVIDER_KINDS` catalog with the live connection list and the
 * available-models list.
 *
 * Per the spec (`REQ-6 Catalog Metadata Source`): the catalog view
 * derives kind-level metadata (displayName, defaultBaseUrl, icon,
 * description) from the static `PROVIDER_KINDS` constant, and
 * connection counts from `GET /api/providers`. Model ids come from
 * `GET /api/models` (joined with active connections inside
 * `useAvailableModels`).
 *
 * The composable is **read-only** — it does not fetch. Callers
 * (e.g. `ProvidersView`) are responsible for invoking
 * `useProviders().fetch()` and `useAvailableModels().fetch()` on
 * mount. Before either fetch resolves, `connectionCount` is 0 and
 * `configuredModels` is empty.
 */
import { type ComputedRef, computed, type Ref } from "vue";
import { useAvailableModels } from "@/composables/useAvailableModels";
import { useProviderDescriptors } from "@/composables/useProviderDescriptors";
import { useProviders } from "@/composables/useProviders";
import type {
	AuthType,
	CatalogEntry,
	CategoryKind,
	ProviderKind,
} from "@/config/providerCatalog";
import type { ProviderConnectionResponse } from "@/lib/api";
import { isConnectionFailed } from "@/lib/connectionStatus";

export { isConnectionFailed };

/** A catalog entry enriched with live, per-kind derived data. */
export interface ProviderCatalogItem extends CatalogEntry {
	/** Stable visual identity when one provider kind has multiple auth options. */
	readonly catalogKey?: string;
	/** Authentication method fixed by this catalog option, when applicable. */
	readonly authType?: AuthType;
	readonly label: string;
	readonly iconKey: string;
	/** Number of connections of this kind (all states). */
	readonly connectionCount: number;
	/** Number of enabled (`isActive`) connections of this kind. */
	readonly activeConnectionCount: number;
	/** Number of connections of this kind currently in a failed/error state. */
	readonly failedConnectionCount: number;
	/** Whether at least one connection of this kind is currently active. */
	readonly hasActiveConnections: boolean;
	/** Whether this kind has connections and every one of them is disabled. */
	readonly allDisabled: boolean;
	/**
	 * Models configured across active connections of this kind.
	 * Deduped. Empty until `useAvailableModels().fetch()` resolves.
	 */
	readonly configuredModels: readonly string[];
}

export interface UseProviderCatalog {
	/** Fetches the authoritative descriptor list from the management API. */
	fetch: () => Promise<void>;
	readonly loading: Ref<boolean>;
	readonly error: Ref<string | null>;
	/**
	 * All catalog items, one per `ProviderKind`, in the order defined
	 * by `PROVIDER_KINDS`. Reactively updates when the underlying
	 * connection list or models list changes.
	 */
	readonly items: ComputedRef<readonly ProviderCatalogItem[]>;
	/** Filtered view: items belonging to a single category. */
	byCategory: (
		category: CategoryKind,
	) => ComputedRef<readonly ProviderCatalogItem[]>;
	/** Find a single item by its `ProviderKind`. Returns `null` if absent. */
	byKind: (kind: ProviderKind) => ComputedRef<ProviderCatalogItem | null>;
}

export function useProviderCatalog(
	providersSource?: Ref<readonly ProviderConnectionResponse[]>,
): UseProviderCatalog {
	const providers = providersSource ?? useProviders().providers;
	const { modelsByProvider } = useAvailableModels();
	const {
		catalog: descriptorCatalog,
		fetch,
		loading,
		error,
	} = useProviderDescriptors();

	/**
	 * Pre-index the available-models output by `providerKind` so the
	 * `items` computed can aggregate models in O(1) per kind. The index
	 * is rebuilt whenever `modelsByProvider` changes.
	 */
	const modelsByKind = computed<ReadonlyMap<ProviderKind, readonly string[]>>(
		() => {
			const acc = new Map<ProviderKind, Set<string>>();
			for (const entry of modelsByProvider.value) {
				const kind = entry.provider.providerKind;
				const bucket = acc.get(kind) ?? new Set<string>();
				for (const model of entry.models) {
					bucket.add(model);
				}
				acc.set(kind, bucket);
			}
			const out = new Map<ProviderKind, readonly string[]>();
			for (const [kind, set] of acc) {
				// `localeCompare` keeps the ordering alphabetical and locale-aware
				// instead of relying on the default UTF-16 code-unit order.
				out.set(
					kind,
					[...set].sort((a, b) => a.localeCompare(b)),
				);
			}
			return out;
		},
	);

	const items = computed<readonly ProviderCatalogItem[]>(() => {
		const providersByKind = new Map<ProviderKind, number>();
		const activeCountByKind = new Map<ProviderKind, number>();
		const failedCountByKind = new Map<ProviderKind, number>();
		for (const p of providers.value) {
			const kind = p.providerKind;
			providersByKind.set(kind, (providersByKind.get(kind) ?? 0) + 1);
			if (p.isActive) {
				activeCountByKind.set(kind, (activeCountByKind.get(kind) ?? 0) + 1);
			}
			if (isConnectionFailed(p)) {
				failedCountByKind.set(kind, (failedCountByKind.get(kind) ?? 0) + 1);
			}
		}
		return descriptorCatalog.value.map((entry) => {
			const connectionCount = providersByKind.get(entry.kind) ?? 0;
			const activeConnectionCount = activeCountByKind.get(entry.kind) ?? 0;
			const failedConnectionCount = failedCountByKind.get(entry.kind) ?? 0;
			const hasActiveConnections = activeConnectionCount > 0;
			return {
				...entry,
				connectionCount,
				activeConnectionCount,
				failedConnectionCount,
				hasActiveConnections,
				allDisabled: connectionCount > 0 && !hasActiveConnections,
				configuredModels: modelsByKind.value.get(entry.kind) ?? [],
				label: entry.label,
			};
		});
	});

	return {
		fetch,
		loading,
		error,
		items,
		byCategory: (category) =>
			computed(() => items.value.filter((i) => i.category === category)),
		byKind: (kind) =>
			computed(() => items.value.find((i) => i.kind === kind) ?? null),
	};
}

<script lang="ts" setup>

/**
 * ProvidersView — catalog of all supported providers.
 *
 * Replaces the legacy two-tab list/quotes layout. The "Quotes" tab
 * moves to its own dedicated route (`/providers/quota` → Phase 6),
 * keeping this view focused on provider discovery + connection setup.
 *
 * Renders a search + category filter at the top, then 7 sections
 * (Compatible / OAuth / IDE / API Key / Free / Local / Other) populated
 * from `useProviderCatalog`. Click a provider card to open its per-kind
 * details view at `/providers/:kind` and use its connection actions.
 */

import {router as inertiaRouter} from "@inertiajs/vue3";
import {SearchX} from "@lucide/vue";
import {computed, onMounted, onScopeDispose, ref} from "vue";
import {useI18n} from "vue-i18n";
import {useRouter} from "vue-router";
import AddProviderDialog from "@/components/AddProviderDialog.vue";
import CompatibleConnectionsSection from "@/components/CompatibleConnectionsSection.vue";
import EmptyState from "@/components/EmptyState.vue";
import ErrorBanner from "@/components/ErrorBanner.vue";
import LoadingState from "@/components/LoadingState.vue";
import PageHeader from "@/components/PageHeader.vue";
import ProviderCatalogFilter, {type CategoryFilter,} from "@/components/ProviderCatalogFilter.vue";
import ProviderCategorySection from "@/components/ProviderCategorySection.vue";
import SiwcAccountsSection from "@/components/SiwcAccountsSection.vue";
import {Button} from "@/components/ui/button";
import {useAvailableModels} from "@/composables/useAvailableModels";
import type {ProviderCatalogItem} from "@/composables/useProviderCatalog";
import {useProviderCatalog} from "@/composables/useProviderCatalog";
import {useProviders} from "@/composables/useProviders";
import {CATEGORIES, type ProviderKind} from "@/config/providerCatalog";
import {type CodexAccountsResponse, type ProviderConnectionResponse, useApi} from "@/lib/api";
import {isConnectionFailed} from "@/lib/connectionStatus";

const props = withDefaults(defineProps<{
  initialProviders?: ProviderConnectionResponse[];
  initialProviderDescriptors?: boolean;
  inertiaPage?: boolean;
}>(), {
  initialProviderDescriptors: false,
  inertiaPage: false,
});
const {t} = useI18n();
const router = props.inertiaPage ? null : useRouter();
const api = useApi();

const {providers, update, setKindActive, test, fetch, loading, error} = useProviders(
  props.initialProviders,
);
const {fetch: fetchModels} = useAvailableModels();
const {
  items,
  fetch: fetchDescriptors,
  loading: descriptorsLoading,
  error: descriptorsError
} = useProviderCatalog(providers);

const searchQuery = ref("");
const activeCategory = ref<CategoryFilter>("all");
const codexAccounts = ref<CodexAccountsResponse | null>(null);
const codexAccountsLoading = ref(true);
const codexAccountsError = ref(false);
let codexAccountsRequestId = 0;
let codexAccountsController: AbortController | undefined;

async function fetchCodexAccounts() {
  codexAccountsController?.abort();
  const controller = new AbortController();
  codexAccountsController = controller;
  const requestId = ++codexAccountsRequestId;
  codexAccountsLoading.value = true;
  codexAccountsError.value = false;

  try {
    const result = await api.getCodexAccounts(controller.signal);
    if (controller.signal.aborted || requestId !== codexAccountsRequestId) return;
    codexAccounts.value = result;
    codexAccountsLoading.value = false;
  } catch {
    if (!controller.signal.aborted && requestId === codexAccountsRequestId) {
      codexAccounts.value = null;
      codexAccountsLoading.value = false;
      codexAccountsError.value = true;
    }
  }
}

onScopeDispose(() => codexAccountsController?.abort());

onMounted(() => {
  if (props.initialProviders === undefined) void fetch();
  void fetchModels();
  if (!props.initialProviderDescriptors) void fetchDescriptors();
  void fetchCodexAccounts();
});

const catalogOptions = computed<readonly ProviderCatalogItem[]>(() =>
  items.value.flatMap((item) => {
    if (item.kind !== "azure-openai") {
      return [{...item, catalogKey: item.kind}];
    }

    return item.authTypes.map((authType) => {
      const wireAuthType = authType === "apikey" ? "apiKey" : "oauth";
      const connections = providers.value.filter(
        (connection) =>
          connection.providerKind === item.kind &&
          connection.authType === wireAuthType,
      );
      const connectionCount = connections.length;
      const activeConnectionCount = connections.filter(
        (connection) => connection.isActive,
      ).length;

      return {
        ...item,
        authType,
        authTypes: [authType],
        catalogKey: `azure-openai-${authType === "apikey" ? "api-key" : "oauth"}`,
        category: authType === "apikey" ? "api-key" : "oauth",
        displayNameKey:
          authType === "apikey"
            ? "providers.kind.azureOpenaiApiKey.name"
            : "providers.kind.azureOpenaiOauth.name",
        descriptionKey:
          authType === "apikey"
            ? "providers.kind.azureOpenaiApiKey.description"
            : "providers.kind.azureOpenaiOauth.description",
        connectionCount,
        activeConnectionCount,
        failedConnectionCount: connections.filter(isConnectionFailed).length,
        hasActiveConnections: activeConnectionCount > 0,
        allDisabled: connectionCount > 0 && activeConnectionCount === 0,
      };
    });
  }),
);

const filteredByCategory = computed(() => {
  const query = searchQuery.value.trim().toLowerCase();
  const hideDisabledCodex = codexAccounts.value?.enabled === false;
  const matches = (item: ProviderCatalogItem) => {
    if (hideDisabledCodex && item.kind === "openai-codex") return false;
    if (query === "") return true;
    const authTypeLabel = item.authType
      ? t(
        item.authType === "apikey"
          ? "providers.form.authTypeApikey"
          : "providers.form.authTypeOauth",
      ).toLowerCase()
      : "";
    return (
      item.kind.toLowerCase().includes(query) ||
      t(item.displayNameKey).toLowerCase().includes(query) ||
      authTypeLabel.includes(query)
    );
  };
  return CATEGORIES.map((category) => ({
    category,
    items: catalogOptions.value.filter(
      (item) => item.category === category.kind && matches(item),
    ),
  }));
});

const compatibleConnections = computed(() => {
  const query = searchQuery.value.trim().toLowerCase();
  return providers.value.filter((connection) =>
    ["openai-compatible", "anthropic-compatible"].includes(connection.providerKind) &&
    (query === "" || connection.name.toLowerCase().includes(query) || connection.providerKind.includes(query)),
  );
});

const showCompatible = computed(() =>
  (activeCategory.value === "all" || activeCategory.value === "compatible") &&
  (searchQuery.value.trim() === "" || compatibleConnections.value.length > 0),
);

// The SIWC section counts as one match whenever it is shown, so searching for
// it never also shows the "no results" state.
const totalMatches = computed(() =>
  visibleSections.value.reduce((sum, entry) => sum + entry.items.length, 0) +
  (showCompatible.value ? compatibleConnections.value.length : 0) +
  (showSiwc.value ? 1 : 0),
);

// Sign in with ChatGPT is an OAuth provider with its own management card. It
// is always listed (whatever the Codex or SIWC configuration) unless the user
// filters to another category or searches for something else.
const showSiwc = computed(() => {
  if (activeCategory.value !== "all" && activeCategory.value !== "oauth") return false;
  const query = searchQuery.value.trim().toLowerCase();
  return (
    query === "" ||
    ["chatgpt", "siwc", "sign in", "openai", "oauth", t("providers.siwc.title").toLowerCase()]
      .some((term) => term.includes(query) || query.includes(term))
  );
});

const isFiltering = computed(
  () => searchQuery.value.trim() !== "" || activeCategory.value !== "all",
);

const visibleSections = computed(() => {
  if (activeCategory.value === "all") {
    return filteredByCategory.value.filter((entry) => entry.category.kind !== "compatible");
  }
  return filteredByCategory.value.filter(
    (entry) => entry.category.kind === activeCategory.value && entry.category.kind !== "compatible",
  );
});

// AddProviderDialog state (used by CompatibleConnectionsSection)
const addDialogOpen = ref(false);
const addDialogKind = ref<ProviderKind | undefined>(undefined);
const togglingKinds = ref(new Set<ProviderKind>());

async function handleToggleProvider({kind, enabled}: { kind: ProviderKind; enabled: boolean }) {
  if (togglingKinds.value.has(kind)) return;
  togglingKinds.value = new Set([...togglingKinds.value, kind]);
  try {
    await setKindActive(kind, enabled);
    void fetchModels();
  } finally {
    const next = new Set(togglingKinds.value);
    next.delete(kind);
    togglingKinds.value = next;
  }
}

function openAddDialog(kind: ProviderKind) {
  if (kind === "openai-codex") {
    if (props.inertiaPage) {
      inertiaRouter.visit(`/dashboard/providers/${kind}`);
    } else {
      void router?.push(`/providers/${kind}`);
    }
    return;
  }
  addDialogKind.value = kind;
  addDialogOpen.value = true;
}

function onSaved() {
  addDialogOpen.value = false;
  void fetch();
}

function onDeleted() {
  addDialogOpen.value = false;
  void fetch();
}
</script>

<template>
  <div class="space-y-6">
    <PageHeader
      :description="t('providers.catalog.subtitle')"
      :title="t('providers.catalog.title')"
    />

    <ErrorBanner v-if="error" :message="error" :on-retry="fetch"/>
    <ErrorBanner
      v-if="codexAccountsError"
      :message="t('providers.codex.error')"
      :on-retry="fetchCodexAccounts"
    />

    <ProviderCatalogFilter
      v-model:active-category="activeCategory"
      v-model:search-query="searchQuery"
    />

    <LoadingState v-if="(descriptorsLoading || loading) && items.length === 0"/>
    <template v-else>
      <ErrorBanner v-if="descriptorsError" :message="descriptorsError" :on-retry="fetchDescriptors"/>

      <SiwcAccountsSection v-if="showSiwc"/>

      <CompatibleConnectionsSection
        v-if="showCompatible"
        :providers="compatibleConnections"
        :refresh="fetch"
        :test="test"
        :update="update"
        @add="openAddDialog"
      />

      <ProviderCategorySection
        v-for="entry in visibleSections"
        :key="entry.category.kind"
        :category="entry.category"
        :codex-accounts="codexAccounts"
        :codex-accounts-loading="codexAccountsLoading"
        :items="entry.items"
        :inertia-page="props.inertiaPage"
        :toggling-kinds="togglingKinds"
        @toggle="handleToggleProvider"
      />

      <EmptyState
        v-if="totalMatches === 0 && !descriptorsError"
        :description="t('providers.catalog.noResults')"
        :icon="SearchX"
        :title="t('common.noResults')"
      >
        <template #actions>
          <Button
            v-if="isFiltering"
            size="sm"
            variant="outline"
            @click="searchQuery = ''; activeCategory = 'all'"
          >
            {{ t('providers.catalog.filterAll') }}
          </Button>
        </template>
      </EmptyState>
    </template>

    <AddProviderDialog
      v-model:open="addDialogOpen"
      :provider-kind="addDialogKind"
      mode="create"
      @deleted="onDeleted"
      @saved="onSaved"
    />
  </div>
</template>

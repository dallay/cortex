<script lang="ts" setup>
/**
 * ProviderDetailsView — per-kind connection management screen.
 *
 * Reached via `/providers/:providerKind`. Surfaces provider header metadata,
 * a provider-level enable/disable switch, a connections toolbar (Test All,
 * search, status filter pills, sort order), and rich `ConnectionListItem` rows
 * (or `CodexAccountsSection` for `openai-codex`).
 *
 * If the `providerKind` route param does not match a known `ProviderKind`,
 * the view redirects to `/providers`.
 */

import {router as inertiaRouter} from "@inertiajs/vue3";
import {
  AlertCircle,
  ArrowLeft,
  ExternalLink,
  Loader2,
  Play,
  Plus,
  RefreshCw,
  Search,
  SearchX,
} from "@lucide/vue";
import {computed, onMounted, ref, watch} from "vue";
import {useI18n} from "vue-i18n";
import {useRoute, useRouter} from "vue-router";
import AddProviderDialog from "@/components/AddProviderDialog.vue";
import CodexAccountsSection, {
  type CodexAccountsSummary,
} from "@/components/CodexAccountsSection.vue";
import ConnectionListItem from "@/components/ConnectionListItem.vue";
import EmptyState from "@/components/EmptyState.vue";
import ErrorBanner from "@/components/ErrorBanner.vue";
import LoadingState from "@/components/LoadingState.vue";
import ProviderIcon from "@/components/ProviderIcon.vue";
import {Badge} from "@/components/ui/badge";
import {Button} from "@/components/ui/button";
import {Input} from "@/components/ui/input";
import {Switch} from "@/components/ui/switch";
import {useAvailableModels} from "@/composables/useAvailableModels";
import {useProviderDescriptors} from "@/composables/useProviderDescriptors";
import {useProviders} from "@/composables/useProviders";
import type {AuthType, ProviderKind} from "@/config/providerCatalog";
import type {ProviderConnectionResponse} from "@/lib/api";
import {isConnectionFailed} from "@/lib/connectionStatus";

type ConnectionStatusFilter = "all" | "active" | "error" | "disabled";
type ConnectionSortBy = "priority" | "name" | "status";

const props = withDefaults(defineProps<{
  inertiaPage?: boolean;
  providerKind?: string;
  initialProviders?: ProviderConnectionResponse[];
  initialProviderDescriptors?: boolean;
}>(), {
  inertiaPage: false,
  initialProviderDescriptors: false,
});
const route = props.inertiaPage ? null : useRoute();
const router = props.inertiaPage ? null : useRouter();
const {t} = useI18n();

const {
  catalog,
  fetch: fetchDescriptors,
  loading: descriptorsLoading,
  error: descriptorsError,
} = useProviderDescriptors();

const providerKindParam = computed<ProviderKind | null>(() => {
  const param = props.inertiaPage
    ? props.providerKind
    : route?.params.providerKind;
  if (typeof param === "string" && catalog.value.some((entry) => entry.kind === param)) {
    return param as ProviderKind;
  }
  return null;
});

watch(
  [providerKindParam, descriptorsLoading, descriptorsError],
  ([value]) => {
    if (value === null && catalog.value.length && !descriptorsLoading.value && !descriptorsError.value) {
      if (props.inertiaPage) {
        inertiaRouter.visit("/dashboard/providers");
      } else {
        void router?.replace("/providers");
      }
    }
  },
  {immediate: true},
);

const entry = computed(() => {
  const kind = providerKindParam.value;
  return kind ? catalog.value.find((item) => item.kind === kind) ?? null : null;
});

const providerName = computed(() =>
  entry.value?.displayNameKey
    ? t(entry.value.displayNameKey)
    : (entry.value?.label ?? ""),
);
const isAzureOpenAi = computed(() => providerKindParam.value === "azure-openai");
const supportsAzureApiKey = computed(() => entry.value?.authTypes.includes("apikey") ?? false);
const supportsAzureOAuth = computed(() => entry.value?.authTypes.includes("oauth") ?? false);

const {providers, loading, error, fetch, test, update, setKindActive, remove, refreshOAuth} =
  useProviders(props.initialProviders);
const {modelsByProvider, fetch: fetchModels} = useAvailableModels();

onMounted(() => {
  if (!props.initialProviderDescriptors) void fetchDescriptors();
  if (props.initialProviders === undefined) void fetch();
  void fetchModels();
});

function navigateToProviders() {
  if (props.inertiaPage) {
    inertiaRouter.visit("/dashboard/providers");
  } else {
    void router?.push("/providers");
  }
}

const connectionIdsForKind = computed(() => {
  const kind = providerKindParam.value;
  if (!kind) return new Set<string>();
  return new Set(
    providers.value.filter((p) => p.providerKind === kind).map((p) => p.id),
  );
});

const connections = computed(() =>
  providers.value.filter((p) => connectionIdsForKind.value.has(p.id)),
);

const activeConnectionsCount = computed(
  () => connections.value.filter((c) => c.isActive).length,
);

const failedConnectionsCount = computed(
  () => connections.value.filter((c) => isConnectionFailed(c)).length,
);

const disabledConnectionsCount = computed(
  () => connections.value.filter((c) => !c.isActive).length,
);

const hasActiveConnections = computed(() => activeConnectionsCount.value > 0);

const modelsByConnection = computed(() => {
  const map = new Map<string, string[]>();
  for (const item of modelsByProvider.value) {
    if (connectionIdsForKind.value.has(item.provider.id)) {
      map.set(item.provider.id, item.models);
    }
  }
  return map;
});

// Toolbar state: search, status filter, sort
const searchQuery = ref("");
const statusFilter = ref<ConnectionStatusFilter>("all");
const sortBy = ref<ConnectionSortBy>("priority");

const statusCounts = computed(() => ({
  all: connections.value.length,
  active: connections.value.filter((c) => c.isActive && !isConnectionFailed(c)).length,
  error: failedConnectionsCount.value,
  disabled: disabledConnectionsCount.value,
}));

const filteredConnections = computed(() => {
  const query = searchQuery.value.trim().toLowerCase();
  const filtered = connections.value.filter((conn) => {
    if (statusFilter.value === "active" && (!conn.isActive || isConnectionFailed(conn))) {
      return false;
    }
    if (statusFilter.value === "error" && !isConnectionFailed(conn)) {
      return false;
    }
    if (statusFilter.value === "disabled" && conn.isActive) {
      return false;
    }
    if (!query) return true;
    const models = modelsByConnection.value.get(conn.id) ?? [];
    return (
      conn.name.toLowerCase().includes(query) ||
      conn.providerRuntimeId.toLowerCase().includes(query) ||
      conn.id.toLowerCase().includes(query) ||
      models.some((model) => model.toLowerCase().includes(query))
    );
  });

  return [...filtered].sort((a, b) => {
    if (sortBy.value === "name") {
      return a.name.localeCompare(b.name);
    }
    if (sortBy.value === "status") {
      const rank = (conn: (typeof filtered)[number]) => {
        if (isConnectionFailed(conn)) return 0;
        if (!conn.isActive) return 2;
        return 1;
      };
      return rank(a) - rank(b) || a.priority - b.priority;
    }
    return a.priority - b.priority || a.name.localeCompare(b.name);
  });
});

const isFiltering = computed(
  () => searchQuery.value.trim() !== "" || statusFilter.value !== "all",
);

const testingIds = ref(new Set<string>());
const busyIds = ref(new Set<string>());
const testingAll = ref(false);
const togglingProvider = ref(false);

function isTesting(id: string) {
  return testingIds.value.has(id);
}

function isBusy(id: string) {
  return busyIds.value.has(id);
}

async function handleTest(id: string) {
  testingIds.value = new Set([...testingIds.value, id]);
  try {
    const result = await test(id);
    if (result) {
      if (result.valid) {
        console.info(t("providers.details.testSuccess"));
      } else {
        console.warn(
          t("providers.details.testFailure", {
            error: result.error ?? "unknown",
          }),
        );
      }
    }
    await fetch();
  } finally {
    const next = new Set(testingIds.value);
    next.delete(id);
    testingIds.value = next;
  }
}

async function handleTestAll() {
  if (testingAll.value || connections.value.length === 0) return;
  testingAll.value = true;
  try {
    for (const conn of connections.value) {
      testingIds.value = new Set([...testingIds.value, conn.id]);
      try {
        await test(conn.id);
      } finally {
        const next = new Set(testingIds.value);
        next.delete(conn.id);
        testingIds.value = next;
      }
    }
    await fetch();
  } finally {
    testingAll.value = false;
  }
}

async function handleOAuthRefresh(id: string) {
  if (!providerKindParam.value) return;
  busyIds.value = new Set([...busyIds.value, id]);
  try {
    await refreshOAuth(providerKindParam.value, id);
  } finally {
    const next = new Set(busyIds.value);
    next.delete(id);
    busyIds.value = next;
  }
}

async function handleToggle({id, enabled}: { id: string; enabled: boolean }) {
  const conn = providers.value.find((p) => p.id === id);
  if (!conn) return;
  busyIds.value = new Set([...busyIds.value, id]);
  try {
    await update(id, {expectedUpdatedAt: conn.updatedAt, isActive: enabled});
  } finally {
    const next = new Set(busyIds.value);
    next.delete(id);
    busyIds.value = next;
  }
}

async function handleToggleProvider(enabled: boolean) {
  const kind = providerKindParam.value;
  if (!kind || togglingProvider.value) return;
  togglingProvider.value = true;
  try {
    await setKindActive(kind, enabled);
    void fetchModels();
  } finally {
    togglingProvider.value = false;
  }
}

async function handleDelete(id: string) {
  if (!globalThis.confirm(t("providers.details.deleteConfirm"))) return;
  busyIds.value = new Set([...busyIds.value, id]);
  try {
    await remove(id);
  } finally {
    const next = new Set(busyIds.value);
    next.delete(id);
    busyIds.value = next;
  }
}

// AddProviderDialog state
const addDialogOpen = ref(false);
const editDialogOpen = ref(false);
const editingId = ref<string | null>(null);
const addDialogAuthType = ref<AuthType | undefined>();

function openAddDialog(authType?: AuthType) {
  addDialogAuthType.value = authType;
  addDialogOpen.value = true;
}

function openEditDialog(id: string) {
  addDialogAuthType.value = undefined;
  editingId.value = id;
  editDialogOpen.value = true;
}

const isCodex = computed(() => providerKindParam.value === "openai-codex");
const codexSection = ref<InstanceType<typeof CodexAccountsSection> | null>(null);
const codexSummary = ref<CodexAccountsSummary>({
  accountCount: 0,
  canStart: false,
  busy: false,
  pending: false,
});

function closeProviderDialog() {
  addDialogOpen.value = false;
  editDialogOpen.value = false;
  editingId.value = null;
  addDialogAuthType.value = undefined;
  void fetch();
}

function handleConnectionSaved(connection: ProviderConnectionResponse) {
  const index = providers.value.findIndex((item) => item.id === connection.id);
  if (index === -1) {
    providers.value.push(connection);
  } else {
    providers.value[index] = connection;
  }
  closeProviderDialog();
}

const statusFilterOptions: readonly { value: ConnectionStatusFilter; labelKey: string }[] = [
  {value: "all", labelKey: "providers.details.filterAll"},
  {value: "active", labelKey: "providers.details.filterActive"},
  {value: "error", labelKey: "providers.details.filterError"},
  {value: "disabled", labelKey: "providers.details.filterDisabled"},
];
</script>

<template>
  <div v-if="entry" class="space-y-6">
    <div class="flex items-center gap-2">
      <Button
        :data-testid="'back-to-catalog'"
        size="sm"
        variant="ghost"
        @click="navigateToProviders"
      >
        <ArrowLeft class="size-4 mr-1"/>
        {{ t('providers.details.backToCatalog') }}
      </Button>
    </div>

    <div class="flex flex-wrap items-start justify-between gap-4">
      <div class="flex items-start gap-3 min-w-0">
        <div class="size-11 rounded-xl bg-primary/10 flex items-center justify-center shrink-0">
          <ProviderIcon
            :decorative="false"
            :height="28"
            :kind="entry.kind"
            :width="28"
            loading="eager"
          />
        </div>
        <div class="min-w-0">
          <a
            v-if="entry.brandUrl"
            :aria-label="$t('providers.details.opensInNewTab', { providerName })"
            :href="entry.brandUrl"
            class="inline-flex items-center gap-1.5 text-2xl font-semibold tracking-tight hover:underline focus-visible:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary rounded-sm"
            rel="noopener noreferrer"
            target="_blank"
          >
            <span>{{ providerName }}</span>
            <ExternalLink :size="16" aria-hidden="true" class="opacity-60 shrink-0"/>
          </a>
          <h1
            v-else
            class="text-2xl font-semibold tracking-tight"
          >
            {{ providerName }}
          </h1>
          <div class="flex items-center gap-2 flex-wrap mt-1">
            <p class="text-sm text-muted-foreground tabular-nums">
              {{
                isCodex
                  ? (codexSummary.accountCount > 0
                    ? t('providers.codex.accountsSummary', codexSummary.accountCount)
                    : t('providers.details.subtitle', {providerName}))
                  : (connections.length > 0
                    ? t('providers.catalog.connectionsCount', connections.length)
                    : t('providers.details.subtitle', {providerName}))
              }}
            </p>
            <template v-if="!isCodex && connections.length > 0">
              <Badge
                v-if="failedConnectionsCount > 0"
                class="text-xs tabular-nums gap-1"
                data-testid="provider-details-failed-badge"
                variant="destructive"
              >
                <AlertCircle aria-hidden="true" class="size-3"/>
                {{ t('providers.catalog.failedCount', failedConnectionsCount) }}
              </Badge>
            </template>
          </div>
        </div>
      </div>

      <div class="flex items-center gap-3 shrink-0">
        <div
          v-if="!isCodex && connections.length > 0"
          class="flex items-center gap-2 rounded-lg border bg-card px-3 py-1.5"
        >
          <span class="text-xs font-medium text-muted-foreground">
            {{
              hasActiveConnections ? t('providers.catalog.active') : t('providers.catalog.disabled')
            }}
          </span>
          <Switch
            :aria-label="hasActiveConnections ? t('providers.catalog.disableProvider', {name: providerName}) : t('providers.catalog.enableProvider', {name: providerName})"
            :disabled="togglingProvider"
            :model-value="hasActiveConnections"
            data-testid="provider-details-toggle"
            @update:model-value="handleToggleProvider"
          />
        </div>
        <Button
          v-if="isCodex"
          :data-testid="'add-connection'"
          :disabled="!codexSummary.canStart || codexSummary.busy"
          @click="codexSection?.start()"
        >
          <Plus class="size-4 mr-1"/>
          {{ t('providers.codex.start') }}
        </Button>
        <template v-else-if="isAzureOpenAi">
          <Button
            v-if="supportsAzureApiKey"
            :data-testid="'add-connection-apikey'"
            type="button"
            @click="openAddDialog('apikey')"
          >
            <Plus class="size-4 mr-1"/>
            {{ t('providers.details.addConnectionApiKey') }}
          </Button>
          <Button
            v-if="supportsAzureOAuth"
            :data-testid="'add-connection-oauth'"
            type="button"
            variant="outline"
            @click="openAddDialog('oauth')"
          >
            <Plus class="size-4 mr-1"/>
            {{ t('providers.details.addConnectionOAuth') }}
          </Button>
        </template>
        <Button v-else :data-testid="'add-connection'" type="button" @click="openAddDialog()">
          <Plus class="size-4 mr-1"/>
          {{ t('providers.details.addConnection') }}
        </Button>
      </div>
    </div>

    <CodexAccountsSection
      v-if="isCodex"
      ref="codexSection"
      @summary-change="codexSummary = $event"
    />

    <template v-else>
      <ErrorBanner v-if="error" :message="error" :on-retry="fetch"/>

      <LoadingState v-if="loading && connections.length === 0"/>

      <template v-else-if="connections.length > 0">
        <div class="rounded-lg border bg-card p-3 space-y-3">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <h2 class="text-sm font-semibold">
              {{ t('providers.details.connectionsHeading') }}
            </h2>
            <div class="flex items-center gap-2">
              <Button
                :disabled="testingAll || loading"
                data-testid="test-all-connections"
                size="sm"
                type="button"
                variant="outline"
                @click="handleTestAll"
              >
                <Loader2 v-if="testingAll" class="size-3.5 mr-1.5 animate-spin"/>
                <Play v-else class="size-3.5 mr-1.5"/>
                {{
                  testingAll ? t('providers.details.testingAll') : t('providers.details.testAll')
                }}
              </Button>
              <Button
                :disabled="loading"
                data-testid="refresh-connections"
                size="sm"
                type="button"
                variant="outline"
                @click="fetch"
              >
                <RefreshCw class="size-3.5 mr-1.5"/>
                {{ t('providers.details.refresh') }}
              </Button>
            </div>
          </div>

          <div class="flex flex-wrap items-center gap-2 pt-2 border-t border-border/50">
            <div class="relative flex-1 min-w-[200px]">
              <Search
                aria-hidden="true"
                class="size-4 text-muted-foreground absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
              />
              <Input
                v-model="searchQuery"
                :aria-label="t('providers.details.searchPlaceholder')"
                :placeholder="t('providers.details.searchPlaceholder')"
                class="pl-9 h-8 text-sm"
                data-testid="connections-search"
                type="search"
              />
            </div>

            <fieldset
              :aria-label="t('providers.details.filterByStatus')"
              class="flex items-center gap-1 flex-wrap border-0 p-0 m-0"
            >
              <Button
                v-for="option in statusFilterOptions"
                :key="option.value"
                :aria-pressed="statusFilter === option.value"
                :data-testid="`connections-filter-${option.value}`"
                :variant="statusFilter === option.value ? 'default' : 'outline'"
                class="h-8 px-2.5 text-xs tabular-nums"
                size="sm"
                type="button"
                @click="statusFilter = option.value"
              >
                {{ t(option.labelKey) }}
                <span class="ml-1 opacity-75">{{ statusCounts[option.value] }}</span>
              </Button>
            </fieldset>

            <select
              v-model="sortBy"
              :aria-label="t('providers.details.sortBy')"
              class="h-8 rounded-md border border-input bg-background px-2.5 text-xs text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              data-testid="connections-sort"
            >
              <option value="priority">{{ t('providers.details.sortPriority') }}</option>
              <option value="name">{{ t('providers.details.sortName') }}</option>
              <option value="status">{{ t('providers.details.sortStatus') }}</option>
            </select>
          </div>
        </div>

        <div v-if="filteredConnections.length > 0" class="space-y-3">
          <ConnectionListItem
            v-for="conn in filteredConnections"
            :key="conn.id"
            :busy="isBusy(conn.id)"
            :connection="conn"
            :models="modelsByConnection.get(conn.id)"
            :testing="isTesting(conn.id)"
            @delete="handleDelete"
            @edit="openEditDialog"
            @refresh="handleOAuthRefresh"
            @test="handleTest"
            @toggle="handleToggle"
          />
        </div>

        <EmptyState
          v-else
          :description="t('providers.details.noFilterResults')"
          :icon="SearchX"
          :title="t('common.noResults')"
          data-testid="connections-filter-empty"
        >
          <template #actions>
            <Button
              v-if="isFiltering"
              size="sm"
              variant="outline"
              @click="searchQuery = ''; statusFilter = 'all'"
            >
              {{ t('providers.details.filterAll') }}
            </Button>
          </template>
        </EmptyState>
      </template>

      <EmptyState
        v-else
        :data-testid="'provider-empty-state'"
        :title="t('providers.details.noConnections', { providerName })"
      >
        <template #actions>
          <Button v-if="!isAzureOpenAi" type="button" @click="openAddDialog()">
            <Plus class="size-4 mr-1"/>
            {{ t('providers.details.addConnection') }}
          </Button>
        </template>
      </EmptyState>

      <AddProviderDialog
        v-model:open="addDialogOpen"
        :auth-type="addDialogAuthType"
        :provider-kind="providerKindParam ?? undefined"
        mode="create"
        @deleted="closeProviderDialog"
        @saved="handleConnectionSaved"
      />

      <AddProviderDialog
        :connection-id="editingId ?? undefined"
        :open="editDialogOpen"
        :provider-kind="providerKindParam ?? undefined"
        mode="edit"
        @deleted="closeProviderDialog"
        @saved="handleConnectionSaved"
        @update:open="editDialogOpen = $event"
      />
    </template>
  </div>
  <LoadingState v-else-if="descriptorsLoading"/>
  <ErrorBanner
    v-else-if="descriptorsError"
    :message="descriptorsError"
    :on-retry="fetchDescriptors"
  />
</template>

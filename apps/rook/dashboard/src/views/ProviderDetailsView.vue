<script lang="ts" setup>
/**
 * ProviderDetailsView — per-kind connection management screen.
 *
 * Reached via `/providers/:providerKind`. Lists every connection of
 * the given provider kind, with the same CRUD + test affordances
 * previously available on the legacy `ProvidersView` table, scoped to
 * this provider kind only.
 *
 * Connections are joined with `useAvailableModels().modelsByProvider`
 * to surface each connection's configured model list inline.
 *
 * If the `providerKind` route param does not match a known
 * `ProviderKind`, the view redirects to the catalog at `/providers`.
 */

import {ArrowLeft, ExternalLink, Plus} from "@lucide/vue";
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
import {Button} from "@/components/ui/button";
import {useAvailableModels} from "@/composables/useAvailableModels";
import {useProviderDescriptors} from "@/composables/useProviderDescriptors";
import {useProviders} from "@/composables/useProviders";
import type {ProviderKind,} from "@/config/providerCatalog";

const route = useRoute();
const router = useRouter();
const {t} = useI18n();

const {
  catalog,
  fetch: fetchDescriptors,
  loading: descriptorsLoading,
  error: descriptorsError
} = useProviderDescriptors();

const providerKindParam = computed<ProviderKind | null>(() => {
  const param = route.params.providerKind;
  if (typeof param === "string" && catalog.value.some((entry) => entry.kind === param)) {
    return param as ProviderKind;
  }
  return null;
});

watch(
  [providerKindParam, descriptorsLoading, descriptorsError],
  ([value]) => {
    if (value === null && catalog.value.length && !descriptorsLoading.value && !descriptorsError.value) {
      void router.replace("/providers");
    }
  },
  {immediate: true},
);

const entry = computed(() => {
  const kind = providerKindParam.value;
  return kind ? catalog.value.find((entry) => entry.kind === kind) ?? null : null;
});

const providerName = computed(() =>
  entry.value?.displayNameKey
    ? t(entry.value.displayNameKey)
    : (entry.value?.label ?? ""),
);

const {providers, loading, error, fetch, test, update, remove, refreshOAuth} =
  useProviders();
const {modelsByProvider, fetch: fetchModels} = useAvailableModels();

onMounted(() => {
  void fetchDescriptors();
  void fetch();
  void fetchModels();
});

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

const modelsByConnection = computed(() => {
  const map = new Map<string, string[]>();
  for (const entry of modelsByProvider.value) {
    if (connectionIdsForKind.value.has(entry.provider.id)) {
      map.set(entry.provider.id, entry.models);
    }
  }
  return map;
});

const testingIds = ref(new Set<string>());
const busyIds = ref(new Set<string>());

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

async function handleOAuthRefresh(id: string) {
  if (!providerKindParam.value) return;
  busyIds.value = new Set([...busyIds.value, id]);
  try {
    // refreshOAuth already refetches the provider list on success.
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

function openAddDialog() {
  addDialogOpen.value = true;
}

function openEditDialog(id: string) {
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
  void fetch();
}

</script>

<template>
  <div v-if="entry" class="space-y-6">
    <div class="flex items-center gap-2">
      <Button
        :data-testid="'back-to-catalog'"
        size="sm"
        variant="ghost"
        @click="router.push('/providers')"
      >
        <ArrowLeft class="h-4 w-4 mr-1"/>
        {{ t('providers.details.backToCatalog') }}
      </Button>
    </div>

    <div class="flex items-start justify-between gap-3">
      <div>
        <!-- Title: link to the provider's official site when brandUrl is set -->
        <a
          v-if="entry.brandUrl"
          :aria-label="$t('providers.details.opensInNewTab', { providerName })"
          :href="entry.brandUrl"
          class="inline-flex items-center gap-1.5 text-2xl font-semibold tracking-tight hover:underline focus-visible:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary rounded-sm"
          rel="noopener noreferrer"
          target="_blank"
        >
          <ProviderIcon
            :decorative="false"
            :height="28"
            :kind="entry.kind"
            :width="28"
            loading="eager"
          />
          <span>{{ providerName }}</span>
          <ExternalLink :size="16" aria-hidden="true" class="opacity-60 shrink-0"/>
        </a>
        <h1
          v-else
          class="text-2xl font-semibold tracking-tight inline-flex items-center gap-1.5"
        >
          <ProviderIcon
            :decorative="false"
            :height="28"
            :kind="entry.kind"
            :width="28"
            loading="eager"
          />
          <span>{{ providerName }}</span>
        </h1>
        <p class="text-muted-foreground mt-1">
          {{
            isCodex && codexSummary.accountCount > 0
              ? t('providers.codex.accountsSummary', codexSummary.accountCount)
              : t('providers.details.subtitle', {providerName})
          }}
        </p>
      </div>
      <Button
        v-if="isCodex"
        :data-testid="'add-connection'"
        :disabled="!codexSummary.canStart || codexSummary.busy"
        @click="codexSection?.start()"
      >
        <Plus class="h-4 w-4 mr-1"/>
        {{ t('providers.codex.start') }}
      </Button>
      <Button v-else :data-testid="'add-connection'" @click="openAddDialog">
        <Plus class="h-4 w-4 mr-1"/>
        {{ t('providers.details.addConnection') }}
      </Button>
    </div>

    <CodexAccountsSection
      v-if="isCodex"
      ref="codexSection"
      @summary-change="codexSummary = $event"
    />

    <template v-else>
      <ErrorBanner v-if="error" :message="error" @retry="fetch"/>

      <LoadingState v-if="loading && connections.length === 0"/>

      <div v-else-if="connections.length > 0" class="space-y-3">
        <ConnectionListItem
          v-for="conn in connections"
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
        :data-testid="'provider-empty-state'"
        :title="t('providers.details.noConnections', { providerName })"
      >
        <template #actions>
          <Button @click="openAddDialog">
            <Plus class="h-4 w-4 mr-1"/>
            {{ t('providers.details.addConnection') }}
          </Button>
        </template>
      </EmptyState>

      <AddProviderDialog
        v-model:open="addDialogOpen"
        :provider-kind="providerKindParam ?? undefined"
        mode="create"
        @deleted="closeProviderDialog"
        @saved="closeProviderDialog"
      />

      <AddProviderDialog
        :connection-id="editingId ?? undefined"
        :open="editDialogOpen"
        :provider-kind="providerKindParam ?? undefined"
        mode="edit"
        @deleted="closeProviderDialog"
        @saved="closeProviderDialog"
        @update:open="editDialogOpen = $event"
      />
    </template>
  </div>
  <LoadingState v-else-if="descriptorsLoading"/>
  <ErrorBanner
    v-else-if="descriptorsError"
    :message="descriptorsError"
    @retry="fetchDescriptors"
  />
</template>

<script lang="ts" setup>
/**
 * CodexAccountsSection — full-page management surface for linked OpenAI Codex
 * OAuth accounts inside ProviderDetailsView (`/providers/openai-codex`).
 *
 * Replaces the legacy modal-only flow so clicking "Manage accounts" or opening
 * the OpenAI Codex provider page lists all linked accounts with rich metadata,
 * search filtering, inline OAuth linking status, and disconnect confirmation.
 */

import {ExternalLink, Plus, RefreshCw, Search, SearchX} from "@lucide/vue";
import {computed, onMounted, onScopeDispose, ref, watch} from "vue";
import {useI18n} from "vue-i18n";
import CodexAccountListItem from "@/components/CodexAccountListItem.vue";
import EmptyState from "@/components/EmptyState.vue";
import ErrorBanner from "@/components/ErrorBanner.vue";
import LoadingState from "@/components/LoadingState.vue";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import {Button} from "@/components/ui/button";
import {Input} from "@/components/ui/input";
import {type CodexAccountsResponse, useApi} from "@/lib/api";
import {isLoopbackBrowser} from "@/lib/browserHost";

export interface CodexAccountsSummary {
  accountCount: number;
  canStart: boolean;
  busy: boolean;
  pending: boolean;
}

const emit = defineEmits<{
  summaryChange: [summary: CodexAccountsSummary];
}>();

const {t} = useI18n();
const api = useApi();

const snapshot = ref<CodexAccountsResponse | null>(null);
const login = ref<{ id: string; authUrl: string } | undefined>(undefined);
const activeAttemptId = ref<string | null>(null);
const busy = ref(false);
const error = ref(false);
const searchQuery = ref("");
const disconnectDialogOpen = ref(false);
const disconnectingAccount = ref<string | null>(null);
const browserIsLocal = isLoopbackBrowser();

let timer: ReturnType<typeof setTimeout> | undefined;
let activeRequest: AbortController | undefined;
let disposed = false;

const pending = computed(() =>
  snapshot.value?.attempt?.status === "pending" ? snapshot.value.attempt : undefined,
);

const link = computed(() =>
  pending.value?.id === login.value?.id ? login.value?.authUrl : undefined,
);

const canStart = computed(() =>
  Boolean(snapshot.value?.enabled && browserIsLocal && !pending.value),
);

const filteredAccounts = computed(() => {
  const accounts = snapshot.value?.accounts ?? [];
  const query = searchQuery.value.trim().toLowerCase();
  if (!query) return accounts;
  return accounts.filter((account) =>
    account.id.toLowerCase().includes(query) ||
    account.email?.toLowerCase().includes(query) ||
    account.name?.toLowerCase().includes(query) ||
    account.planType?.toLowerCase().includes(query) ||
    account.accountId?.toLowerCase().includes(query),
  );
});

watch(
  [snapshot, canStart, busy, pending],
  () => {
    emit("summaryChange", {
      accountCount: snapshot.value?.accounts.length ?? 0,
      canStart: canStart.value,
      busy: busy.value,
      pending: Boolean(pending.value),
    });
  },
  {immediate: true},
);

function stopRefresh() {
  clearTimeout(timer);
  activeRequest?.abort();
}

async function refresh() {
  if (disposed) return;
  stopRefresh();
  const controller = new AbortController();
  activeRequest = controller;
  try {
    const result = await api.getCodexAccounts(controller.signal);
    if (controller.signal.aborted || disposed) return;
    snapshot.value = result;
    error.value = false;
    const attempt = result.attempt;
    if (attempt?.id === activeAttemptId.value && attempt.status !== "pending") {
      activeAttemptId.value = null;
      login.value = undefined;
    }
    if (result.attempt?.status === "pending") {
      timer = setTimeout(refresh, 2000);
    }
  } catch {
    if (!controller.signal.aborted && !disposed) {
      error.value = true;
    }
  }
}

async function mutate(action: () => Promise<void>): Promise<boolean> {
  if (busy.value || disposed) return false;
  busy.value = true;
  error.value = false;
  stopRefresh();
  let succeeded = false;
  let actionFailed = false;
  try {
    await action();
    succeeded = true;
  } catch {
    actionFailed = true;
    if (!disposed) error.value = true;
  } finally {
    if (!disposed) busy.value = false;
    if (!disposed) await refresh();
  }
  if (actionFailed && !disposed) error.value = true;
  return succeeded;
}

async function prepareLogin(result: {id: string; authUrl: string}) {
  let url: URL;
  try {
    url = new URL(result.authUrl);
  } catch {
    await api.cancelCodexLogin(result.id);
    throw new Error("Invalid Codex authorization URL");
  }
  if (
    url.origin !== "https://auth.openai.com" ||
    url.pathname !== "/oauth/authorize" ||
    url.username ||
    url.password
  ) {
    await api.cancelCodexLogin(result.id);
    throw new Error("Invalid Codex authorization URL");
  }
  if (!disposed) {
    activeAttemptId.value = result.id;
    login.value = {id: result.id, authUrl: url.href};
  }
}

function start() {
  if (!canStart.value || busy.value) return;
  void mutate(async () => prepareLogin(await api.startCodexLogin()));
}

function reauthenticate(id: string) {
  if (!canStart.value || busy.value) return;
  void mutate(async () =>
    prepareLogin(await api.reauthenticateCodexAccount(id)),
  );
}

function cancel() {
  const id = pending.value?.id;
  if (id) void mutate(() => api.cancelCodexLogin(id));
}

function retry() {
  if (disposed) return;
  error.value = false;
  void refresh();
}

function requestDisconnect(id: string) {
  disconnectingAccount.value = id;
  disconnectDialogOpen.value = true;
}

function setDisconnectDialogOpen(value: boolean) {
  disconnectDialogOpen.value = value;
  if (!value) disconnectingAccount.value = null;
}

async function confirmDisconnect() {
  const id = disconnectingAccount.value;
  if (id && await mutate(() => api.disconnectCodexAccount(id))) {
    if (snapshot.value) {
      snapshot.value = {
        ...snapshot.value,
        accounts: snapshot.value.accounts.filter((account) => account.id !== id),
      };
    }
    setDisconnectDialogOpen(false);
  }
}

onMounted(() => {
  void refresh();
});

onScopeDispose(() => {
  disposed = true;
  stopRefresh();
});

defineExpose({start, refresh});
</script>

<template>
  <div class="space-y-4" data-testid="codex-accounts-section">
    <p class="text-sm text-muted-foreground">
      {{ t('providers.codex.description') }}
    </p>

    <ErrorBanner v-if="error" :message="t('providers.codex.error')" :on-retry="retry"/>

    <LoadingState v-if="!snapshot && !error"/>

    <template v-else-if="snapshot">
      <div
        v-if="!snapshot.enabled"
        class="rounded-lg border p-4 text-sm text-muted-foreground"
        data-testid="codex-disabled-notice"
      >
        {{ t('providers.codex.disabled') }}
      </div>

      <div
        v-else-if="!browserIsLocal"
        class="rounded-lg border p-4 text-sm text-muted-foreground"
        data-testid="codex-remote-notice"
      >
        {{ t('providers.codex.remoteBrowser') }}
      </div>

      <div
        v-if="snapshot.attempt"
        class="rounded-lg border bg-muted/30 p-4 flex flex-wrap items-center justify-between gap-3"
        data-testid="codex-attempt-banner"
        role="status"
      >
        <p class="text-sm font-medium">
          {{ t(`providers.codex.status.${snapshot.attempt.status}`) }}
        </p>
        <div class="flex flex-wrap items-center gap-2">
          <Button v-if="link && browserIsLocal" as-child size="sm">
            <a :href="link" rel="noopener noreferrer" target="_blank">
              <ExternalLink class="h-4 w-4 mr-1"/>
              {{ t('providers.codex.continue') }}
            </a>
          </Button>
          <Button
            v-if="pending"
            :disabled="busy"
            data-testid="codex-cancel"
            size="sm"
            type="button"
            variant="outline"
            @click="cancel"
          >
            {{ t('common.cancel') }}
          </Button>
        </div>
      </div>

      <template v-if="snapshot.accounts.length > 0">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div class="relative flex-1 min-w-[220px] max-w-md">
            <Search
              aria-hidden="true"
              class="h-4 w-4 text-muted-foreground absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
            />
            <Input
              v-model="searchQuery"
              :aria-label="t('providers.codex.searchPlaceholder')"
              :placeholder="t('providers.codex.searchPlaceholder')"
              class="pl-9"
              data-testid="codex-accounts-search"
              type="search"
            />
          </div>
          <div class="flex items-center gap-2">
            <span class="text-xs text-muted-foreground">
              {{ t('providers.codex.accountsSummary', snapshot.accounts.length) }}
            </span>
            <Button
              :disabled="busy"
              data-testid="codex-refresh"
              size="sm"
              type="button"
              variant="outline"
              @click="retry"
            >
              <RefreshCw class="h-3.5 w-3.5 mr-1"/>
              {{ t('providers.codex.refresh') }}
            </Button>
          </div>
        </div>

        <ul
          v-if="filteredAccounts.length > 0"
          :aria-label="t('providers.codex.accounts')"
          class="space-y-3"
        >
          <li
            v-for="(account, idx) in filteredAccounts"
            :key="account.id"
          >
            <CodexAccountListItem
              :account="account"
              :busy="busy"
              :can-reauthenticate="canStart"
              :index="idx + 1"
              @disconnect="requestDisconnect"
              @reauthenticate="reauthenticate"
            />
          </li>
        </ul>

        <EmptyState
          v-else
          :description="t('providers.codex.noSearchResults')"
          :icon="SearchX"
          :title="t('common.noResults')"
          data-testid="codex-search-empty"
        />
      </template>

      <EmptyState
        v-else
        :title="t('providers.codex.empty')"
        data-testid="codex-empty-state"
      >
        <template #actions>
          <Button
            v-if="canStart"
            :disabled="busy"
            data-testid="codex-start"
            type="button"
            @click="start"
          >
            <Plus class="h-4 w-4 mr-1"/>
            {{ t('providers.codex.start') }}
          </Button>
        </template>
      </EmptyState>
    </template>
  </div>

  <AlertDialog :open="disconnectDialogOpen" @update:open="setDisconnectDialogOpen">
    <AlertDialogContent>
      <AlertDialogHeader>
        <AlertDialogTitle>{{ t('providers.codex.disconnectTitle') }}</AlertDialogTitle>
        <AlertDialogDescription>{{
            t('providers.codex.disconnectDescription')
          }}
        </AlertDialogDescription>
      </AlertDialogHeader>
      <AlertDialogFooter>
        <AlertDialogCancel>{{ t('common.cancel') }}</AlertDialogCancel>
        <AlertDialogAction
          :disabled="busy"
          data-testid="codex-disconnect-confirm"
          @click="confirmDisconnect"
        >
          {{ t('providers.codex.disconnect') }}
        </AlertDialogAction>
      </AlertDialogFooter>
    </AlertDialogContent>
  </AlertDialog>
</template>

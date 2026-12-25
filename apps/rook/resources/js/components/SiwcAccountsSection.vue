<script lang="ts" setup>
/**
 * SiwcAccountsSection — management of Sign in with ChatGPT registrations on a
 * private self-hosted runtime (ADR-0002).
 *
 * The runtime never hosts the browser sign-in: registrations are created with
 * the local CLI ("Continue with ChatGPT") and transferred over SSH, so this
 * section only shows instructions for that, plus per-registration
 * disable/enable, model rediscovery and disconnect. Nothing here carries
 * credential material, and only renewable-session revocation is described.
 */

import {ExternalLink, RefreshCw} from "@lucide/vue";
import {computed, onMounted, onScopeDispose, ref} from "vue";
import {useI18n} from "vue-i18n";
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
import {Badge} from "@/components/ui/badge";
import {Button} from "@/components/ui/button";
import {
  type SiwcAccountResponse,
  type SiwcAccountsResponse,
  type SiwcDisconnectOutcome,
  useApi,
} from "@/lib/api";

const {t} = useI18n();
const api = useApi();

const snapshot = ref<SiwcAccountsResponse | null>(null);
const loading = ref(true);
const error = ref(false);
const busy = ref(false);
// Action failures are kept apart from load failures, so a later list refresh
// (which clears `error`) never hides them and a failed disconnect is distinct.
const actionError = ref<"update" | "disconnect" | null>(null);
const outcome = ref<SiwcDisconnectOutcome | null>(null);
// The dialog's visibility and the account it confirms are separate: the
// confirm action closes the dialog as part of its click, so closing must not
// erase the target the click acts on.
const disconnecting = ref<SiwcAccountResponse | null>(null);
const dialogOpen = ref(false);

let controller: AbortController | undefined;
let disposed = false;

const configured = computed(
  () => snapshot.value !== null && snapshot.value.state !== "not_configured",
);
const notConfigured = computed(() => snapshot.value?.state === "not_configured");

/** Only an https ChatGPT URL from the server is rendered as a link. */
const usageUrl = computed(() => {
  try {
    const url = new URL(snapshot.value?.usageSettingsUrl ?? "");
    return url.protocol === "https:" && url.hostname === "chatgpt.com" ? url.href : null;
  } catch {
    return null;
  }
});

async function refresh() {
  if (disposed) return;
  controller?.abort();
  const current = new AbortController();
  controller = current;
  try {
    const result = await api.getSiwcAccounts(current.signal);
    if (current.signal.aborted || disposed) return;
    snapshot.value = result;
    error.value = false;
  } catch {
    if (!current.signal.aborted && !disposed) error.value = true;
  } finally {
    if (!current.signal.aborted && !disposed) loading.value = false;
  }
}

/**
 * Run an action and report its result at once. The caller refreshes the list
 * afterwards without awaiting it, so a slow or hanging GET never delays the
 * action's feedback.
 */
async function mutate(
  action: () => Promise<void>,
  failure: "update" | "disconnect" = "update",
): Promise<boolean> {
  if (busy.value || disposed) return false;
  busy.value = true;
  actionError.value = null;
  let failed = false;
  try {
    await action();
  } catch {
    failed = true;
  }
  if (disposed) return false;
  busy.value = false;
  if (failed) actionError.value = failure;
  return !failed;
}

async function toggle(account: SiwcAccountResponse) {
  const disable = account.state !== "disabled";
  outcome.value = null;
  await mutate(() => api.setSiwcAccountDisabled(account.id, disable));
  void refresh();
}

async function discover(account: SiwcAccountResponse) {
  outcome.value = null;
  await mutate(async () => {
    await api.discoverSiwcModels(account.id);
  });
  void refresh();
}

function requestDisconnect(account: SiwcAccountResponse) {
  disconnecting.value = account;
  dialogOpen.value = true;
}

function setDialogOpen(open: boolean) {
  dialogOpen.value = open;
}

async function confirmDisconnect() {
  const account = disconnecting.value;
  if (!account) return;
  disconnecting.value = null;
  dialogOpen.value = false;
  outcome.value = null;
  let result: SiwcDisconnectOutcome | null = null;
  const succeeded = await mutate(async () => {
    result = (await api.disconnectSiwcAccount(account.id)).outcome;
  }, "disconnect");
  if (succeeded) {
    outcome.value = result;
    // Remove the row now. `refresh` aborts any list request issued before or
    // during the DELETE, so a stale response cannot bring the row back.
    if (snapshot.value) {
      snapshot.value = {
        ...snapshot.value,
        accounts: snapshot.value.accounts.filter((entry) => entry.id !== account.id),
      };
    }
  }
  void refresh();
}

function retry() {
  error.value = false;
  actionError.value = null;
  void refresh();
}

const canToggle = (account: SiwcAccountResponse) =>
  ["ready", "disabled", "temporarily_unavailable"].includes(account.state);
const canDiscover = (account: SiwcAccountResponse) => account.state === "ready";
const badgeVariant = (account: SiwcAccountResponse) =>
  account.state === "ready" ? "default" : account.state === "disabled" ? "secondary" : "outline";

onMounted(() => void refresh());
onScopeDispose(() => {
  disposed = true;
  controller?.abort();
});

defineExpose({refresh});
</script>

<template>
  <section
    :aria-label="t('providers.siwc.title')"
    class="space-y-4 rounded-lg border p-4"
    data-testid="siwc-accounts-section"
  >
    <header class="flex flex-wrap items-start justify-between gap-3">
      <div class="space-y-1">
        <h2 class="text-base font-semibold">{{ t('providers.siwc.title') }}</h2>
        <p class="text-sm text-muted-foreground">{{ t('providers.siwc.description') }}</p>
      </div>
      <Button
        v-if="usageUrl"
        as-child
        size="sm"
        variant="outline"
      >
        <a
          :href="usageUrl"
          data-testid="siwc-usage-link"
          rel="noopener noreferrer"
          target="_blank"
        >
          <ExternalLink aria-hidden="true" class="h-4 w-4 mr-1"/>
          {{ t('providers.siwc.usage') }}
        </a>
      </Button>
    </header>

    <ErrorBanner
      v-if="actionError === 'disconnect'"
      :message="t('providers.siwc.disconnectFailed')"
      @retry="retry"
    />
    <ErrorBanner
      v-else-if="error || actionError"
      :message="t('providers.siwc.error')"
      @retry="retry"
    />

    <p
      v-if="outcome"
      class="rounded-lg border bg-muted/30 p-3 text-sm"
      data-testid="siwc-outcome"
      role="status"
    >{{
        t(outcome === 'disconnected'
          ? 'providers.siwc.outcome.disconnected'
          : 'providers.siwc.outcome.revocationUnconfirmed')
      }}</p>

    <LoadingState v-if="loading && !snapshot"/>

    <div
      v-else-if="notConfigured"
      class="rounded-lg border bg-muted/30 p-3 text-sm space-y-1"
      data-testid="siwc-setup-required"
      role="note"
    >
      <p class="font-medium">{{ t('providers.siwc.setupTitle') }}</p>
      <p class="text-muted-foreground">{{ t('providers.siwc.setupSteps') }}</p>
    </div>

    <template v-else-if="snapshot && configured">
      <div class="rounded-lg border bg-muted/30 p-3 text-sm space-y-1">
        <p class="font-medium">{{ t('providers.siwc.signInTitle') }}</p>
        <p class="text-muted-foreground">{{ t('providers.siwc.signInSteps') }}</p>
      </div>

      <template v-if="snapshot.accounts.length > 0">
        <p class="text-sm text-muted-foreground">{{ t('providers.siwc.pinGuidance') }}</p>
        <ul class="space-y-3">
          <li
            v-for="account in snapshot.accounts"
            :key="account.id"
            :data-testid="`siwc-account-${account.id}`"
            class="rounded-lg border p-3 space-y-2"
          >
            <div class="flex flex-wrap items-center justify-between gap-2">
              <div class="flex items-center gap-2">
                <span class="font-medium">{{ account.label }}</span>
                <Badge :variant="badgeVariant(account)">
                  {{ t(`providers.siwc.state.${account.state}`) }}
                </Badge>
              </div>
              <fieldset class="m-0 flex flex-wrap gap-2 border-0 p-0">
                <legend class="sr-only">
                  {{ t('providers.siwc.actionsFor', {label: account.label}) }}
                </legend>
                <Button
                  v-if="canToggle(account)"
                  :data-testid="`siwc-toggle-${account.id}`"
                  :disabled="busy"
                  size="sm"
                  type="button"
                  variant="outline"
                  @click="toggle(account)"
                >
                  {{ account.state === 'disabled' ? t('providers.siwc.enable') : t('providers.siwc.disable') }}
                </Button>
                <Button
                  v-if="canDiscover(account)"
                  :data-testid="`siwc-discover-${account.id}`"
                  :disabled="busy"
                  size="sm"
                  type="button"
                  variant="outline"
                  @click="discover(account)"
                >
                  <RefreshCw aria-hidden="true" class="h-3.5 w-3.5 mr-1"/>
                  {{ t('providers.siwc.discover') }}
                </Button>
                <Button
                  :data-testid="`siwc-disconnect-${account.id}`"
                  :disabled="busy"
                  size="sm"
                  type="button"
                  variant="destructive"
                  @click="requestDisconnect(account)"
                >
                  {{ t('providers.siwc.disconnect') }}
                </Button>
              </fieldset>
            </div>
            <dl class="grid gap-1 text-xs text-muted-foreground sm:grid-cols-[auto_1fr] sm:gap-x-3">
              <dt>{{ t('providers.siwc.providerId') }}</dt>
              <dd><code class="break-all">{{ account.providerId }}</code></dd>
              <dt>{{ t('providers.siwc.models') }}</dt>
              <dd>
                <template v-if="account.models.length > 0">
                  {{ account.models.map((model) => model.slug).join(', ') }}
                </template>
                <template v-else>{{ t('providers.siwc.noModels') }}</template>
              </dd>
            </dl>
          </li>
        </ul>
      </template>

      <EmptyState
        v-else
        :title="t('providers.siwc.empty')"
        data-testid="siwc-empty-state"
      />
    </template>
  </section>

  <AlertDialog :open="dialogOpen" @update:open="setDialogOpen">
    <AlertDialogContent>
      <AlertDialogHeader>
        <AlertDialogTitle>{{ t('providers.siwc.disconnectTitle') }}</AlertDialogTitle>
        <AlertDialogDescription>{{ t('providers.siwc.disconnectDescription') }}</AlertDialogDescription>
      </AlertDialogHeader>
      <AlertDialogFooter>
        <AlertDialogCancel>{{ t('common.cancel') }}</AlertDialogCancel>
        <AlertDialogAction
          :disabled="busy"
          data-testid="siwc-disconnect-confirm"
          @click="confirmDisconnect"
        >
          {{ t('providers.siwc.disconnect') }}
        </AlertDialogAction>
      </AlertDialogFooter>
    </AlertDialogContent>
  </AlertDialog>
</template>

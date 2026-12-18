<script lang="ts" setup>
/**
 * CodexAccountListItem — rich row for a linked OpenAI Codex OAuth account
 * in ProviderDetailsView. Displays identity (email / name), connection status,
 * ChatGPT plan badge, copyable local ID, workspace account ID, timestamps,
 * and a disconnect action.
 */

import {AlertCircle, Calendar, Check, CheckCircle2, Clock, Copy, RefreshCw, Trash2,} from "@lucide/vue";
import {computed, onScopeDispose, ref} from "vue";
import {useI18n} from "vue-i18n";
import {Badge} from "@/components/ui/badge";
import {Button} from "@/components/ui/button";
import type {CodexAccountResponse} from "@/lib/api";

const props = defineProps<{
  account: CodexAccountResponse;
  index: number;
  busy?: boolean;
  canReauthenticate?: boolean;
}>();

const emit = defineEmits<{
  disconnect: [id: string];
  reauthenticate: [id: string];
}>();

const {t} = useI18n();

const copied = ref(false);
let copyTimer: ReturnType<typeof setTimeout> | undefined;

const shortId = computed(() =>
  props.account.id.length > 12
    ? `${props.account.id.slice(0, 8)}...`
    : props.account.id,
);

const primaryLabel = computed(() =>
  props.account.email ??
  props.account.name ??
  t("providers.codex.accountId", {id: props.account.id}),
);

const secondaryName = computed(() =>
  props.account.email && props.account.name ? props.account.name : null,
);

const isExpired = computed(() => {
  const exp = props.account.expiresAt;
  return exp !== undefined && exp * 1000 <= Date.now();
});

const formattedLinkedAt = computed(() => {
  const ts = props.account.linkedAt;
  return ts === undefined ? null : new Date(ts * 1000).toLocaleString();
});

const formattedExpiresAt = computed(() => {
  const ts = props.account.expiresAt;
  return ts === undefined ? null : new Date(ts * 1000).toLocaleString();
});

async function copyId() {
  try {
    await navigator.clipboard?.writeText(props.account.id);
    copied.value = true;
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => {
      copied.value = false;
    }, 1800);
  } catch {
    // Ignore clipboard unavailability in restricted browser contexts.
  }
}

onScopeDispose(() => clearTimeout(copyTimer));
</script>

<template>
  <div
    :data-testid="`codex-account-row-${account.id}`"
    class="rounded-lg border bg-card p-4 space-y-3"
  >
    <div class="flex items-start justify-between gap-3">
      <div class="space-y-2 min-w-0 flex-1">
        <div class="flex items-center gap-2 flex-wrap">
          <span class="font-medium break-all">{{ primaryLabel }}</span>
          <span
            v-if="secondaryName"
            class="text-xs text-muted-foreground truncate"
          >
            &middot; {{ secondaryName }}
          </span>
        </div>

        <div class="flex items-center gap-2 flex-wrap text-xs">
          <Badge
            :variant="isExpired ? 'destructive' : 'secondary'"
            class="inline-flex items-center gap-1"
          >
            <AlertCircle v-if="isExpired" class="h-3 w-3"/>
            <CheckCircle2 v-else class="h-3 w-3 text-green-500"/>
            <span>
              {{ isExpired ? t('providers.codex.expired') : t('providers.codex.connected') }}
            </span>
          </Badge>

          <Badge
            v-if="account.planType"
            :data-testid="`codex-plan-${account.id}`"
            class="capitalize"
            variant="outline"
          >
            {{ account.planType }}
          </Badge>

          <span class="font-mono text-muted-foreground">#{{ index }}</span>

          <Button
            :aria-label="t('providers.codex.copyId')"
            :data-testid="`codex-copy-id-${account.id}`"
            :title="account.id"
            class="h-6 px-2 font-mono text-xs text-muted-foreground"
            size="sm"
            type="button"
            variant="ghost"
            @click="copyId"
          >
            <Check v-if="copied" class="h-3 w-3 mr-1 text-green-500"/>
            <Copy v-else class="h-3 w-3 mr-1"/>
            <span>{{ copied ? t('providers.codex.copied') : shortId }}</span>
          </Button>
        </div>

        <div
          v-if="account.accountId || formattedLinkedAt || formattedExpiresAt"
          class="flex items-center gap-x-4 gap-y-1 flex-wrap text-xs text-muted-foreground"
        >
          <span v-if="account.accountId" class="font-mono">
            {{ t('providers.codex.workspaceId', {id: account.accountId}) }}
          </span>
          <span v-if="formattedLinkedAt" class="inline-flex items-center gap-1">
            <Calendar class="h-3 w-3"/>
            {{ t('providers.codex.linkedAt', {date: formattedLinkedAt}) }}
          </span>
          <span v-if="formattedExpiresAt" class="inline-flex items-center gap-1">
            <Clock class="h-3 w-3"/>
            {{ t('providers.codex.expiresAt', {date: formattedExpiresAt}) }}
          </span>
        </div>
      </div>

      <div class="flex flex-col sm:flex-row items-stretch sm:items-center gap-1 shrink-0">
        <Button
          v-if="canReauthenticate !== false"
          :aria-label="t('providers.codex.reauthenticate')"
          :data-testid="`codex-reauth-${account.id}`"
          :disabled="busy"
          size="sm"
          type="button"
          variant="ghost"
          @click="emit('reauthenticate', account.id)"
        >
          <RefreshCw class="h-4 w-4 mr-1"/>
          {{ t('providers.codex.reauthenticate') }}
        </Button>
        <Button
          :aria-label="t('providers.codex.disconnect')"
          :data-testid="`codex-disconnect-${account.id}`"
          :disabled="busy"
          class="text-destructive hover:text-destructive"
          size="sm"
          type="button"
          variant="ghost"
          @click="emit('disconnect', account.id)"
        >
          <Trash2 class="h-4 w-4 mr-1"/>
          {{ t('providers.codex.disconnect') }}
        </Button>
      </div>
    </div>
  </div>
</template>

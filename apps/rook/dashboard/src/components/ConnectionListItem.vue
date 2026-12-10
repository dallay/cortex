<script lang="ts" setup>
/**
 * ConnectionListItem — high-density row in ProviderDetailsView representing
 * a single `ProviderConnectionResponse` with status pill, priority rank,
 * copyable connection ID chip, latency/concurrency metadata, configured models,
 * and inline test / refresh / edit / delete / enable-disable controls.
 */

import {
  Activity,
  AlertCircle,
  Check,
  CheckCircle2,
  Copy,
  Layers,
  Loader2,
  PauseCircle,
  Pencil,
  RefreshCw,
  Trash2,
} from "@lucide/vue";
import {computed, onScopeDispose, ref} from "vue";
import {useI18n} from "vue-i18n";
import {Badge} from "@/components/ui/badge";
import {Button} from "@/components/ui/button";
import {Switch} from "@/components/ui/switch";
import type {ProviderConnectionResponse} from "@/lib/api";
import {isConnectionFailed} from "@/lib/connectionStatus";

const props = defineProps<{
  connection: ProviderConnectionResponse;
  models?: readonly string[];
  testing?: boolean;
  busy?: boolean;
}>();

const emit = defineEmits<{
  test: [id: string];
  refresh: [id: string];
  edit: [id: string];
  delete: [id: string];
  toggle: [payload: { id: string; enabled: boolean }];
}>();

const {t} = useI18n();

const copied = ref(false);
let copyTimer: ReturnType<typeof setTimeout> | undefined;

const enabled = computed(() => props.connection.isActive);
const failed = computed(() => isConnectionFailed(props.connection));

const shortId = computed(() =>
  props.connection.id.length > 12
    ? `${props.connection.id.slice(0, 8)}...`
    : props.connection.id,
);

const showRuntimeId = computed(
  () =>
    props.connection.providerRuntimeId &&
    props.connection.providerRuntimeId !== props.connection.name,
);

const statusBadgeVariant = computed(() => {
  if (failed.value) return "destructive" as const;
  return "secondary" as const;
});

const statusLabel = computed(() => {
  const status = props.connection.testStatus.status;
  if (status === "active") return t("providers.details.statusConnected");
  if (status === "unhealthy") return t("providers.details.statusError");
  if (status === "expired") return t("providers.details.statusExpired");
  if (status === "neverTested") return t("providers.details.statusUntested");
  return status;
});

const visibleModels = computed(() => props.models?.slice(0, 4) ?? []);

const overflowCount = computed(() =>
  Math.max((props.models?.length ?? 0) - visibleModels.value.length, 0),
);

const oauthExpiry = computed(() => {
  const timestamp = props.connection.oauthExpiresAt;
  return timestamp === undefined
    ? null
    : new Date(timestamp * 1000).toLocaleString();
});

async function copyId() {
  try {
    await navigator.clipboard?.writeText(props.connection.id);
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
    :class="[
      'rounded-lg border bg-card p-4 space-y-3 transition-colors',
      !enabled ? 'opacity-70' : '',
    ]"
    :data-testid="`connection-row-${connection.id}`"
  >
    <div class="flex items-start justify-between gap-3">
      <div class="space-y-2 min-w-0 flex-1">
        <div class="flex items-center gap-2 flex-wrap">
          <span class="font-medium text-sm truncate">{{ connection.name }}</span>
          <span
            v-if="showRuntimeId"
            class="text-xs font-mono text-muted-foreground truncate"
          >
            &middot; {{ connection.providerRuntimeId }}
          </span>
        </div>

        <div class="flex items-center gap-1.5 flex-wrap text-xs">
          <Badge
            :variant="statusBadgeVariant"
            class="inline-flex items-center gap-1"
          >
            <Loader2 v-if="testing" class="size-3 animate-spin"/>
            <AlertCircle v-else-if="failed" class="size-3"/>
            <CheckCircle2
              v-else-if="connection.testStatus.status === 'active'"
              class="size-3 text-chart-2"
            />
            <span
              v-else
              aria-hidden="true"
              class="size-1.5 rounded-full bg-muted-foreground"
            />
            <span>{{ statusLabel }}</span>
          </Badge>

          <Badge
            v-if="connection.providerKind === 'azure-openai'"
            :data-testid="`connection-auth-type-${connection.id}`"
            variant="outline"
          >
            {{
              connection.authType === 'oauth'
                ? t('providers.details.authOAuth')
                : t('providers.details.authApiKey')
            }}
          </Badge>

          <Badge v-if="!enabled" class="inline-flex items-center gap-1" variant="outline">
            <PauseCircle aria-hidden="true" class="size-3"/>
            {{ t('providers.compatible.disabled') }}
          </Badge>

          <span
            :data-testid="`connection-priority-${connection.id}`"
            class="font-mono text-muted-foreground tabular-nums px-1"
          >
            #{{ connection.priority }}
          </span>

          <Button
            :aria-label="t('providers.details.copyId')"
            :data-testid="`connection-copy-id-${connection.id}`"
            :title="connection.id"
            class="h-6 px-2 font-mono text-xs text-muted-foreground"
            size="sm"
            type="button"
            variant="ghost"
            @click="copyId"
          >
            <Check v-if="copied" class="size-3 mr-1 text-chart-2"/>
            <Copy v-else class="size-3 mr-1"/>
            <span>{{ copied ? t('providers.details.copied') : shortId }}</span>
          </Button>

          <span
            v-if="connection.testStatus.latencyMs != null"
            class="inline-flex items-center gap-1 text-muted-foreground tabular-nums px-1"
          >
            <Activity aria-hidden="true" class="size-3"/>
            {{ connection.testStatus.latencyMs }}ms
          </span>

          <span
            v-if="connection.config?.maxConcurrent > 0"
            class="inline-flex items-center gap-1 text-muted-foreground tabular-nums px-1"
          >
            <Layers aria-hidden="true" class="size-3"/>
            {{ t('providers.details.maxConcurrent', {count: connection.config.maxConcurrent}) }}
          </span>
        </div>

        <div v-if="connection.oauthStatus" class="flex items-center gap-3 flex-wrap text-xs">
          <span
            :class="connection.oauthStatus === 'connected' ? 'text-chart-2' : 'text-destructive'"
          >
            {{ t(`providers.oauth.status.${connection.oauthStatus}`) }}
          </span>
          <span v-if="oauthExpiry" class="text-muted-foreground">
            {{ t('providers.oauth.expiresAt', {date: oauthExpiry}) }}
          </span>
        </div>

        <p
          v-if="connection.testStatus.error"
          :title="connection.testStatus.error"
          class="rounded-md bg-destructive/10 px-2.5 py-1.5 text-xs text-destructive truncate max-w-2xl"
        >
          {{ connection.testStatus.error }}
        </p>
      </div>

      <div class="flex items-center gap-1 shrink-0">
        <Button
          v-if="connection.authType === 'oauth'"
          :aria-label="t('providers.oauth.refresh')"
          :data-testid="`connection-oauth-refresh-${connection.id}`"
          :disabled="busy || testing"
          :title="t('providers.oauth.refresh')"
          size="sm"
          variant="ghost"
          @click="emit('refresh', connection.id)"
        >
          <RefreshCw :class="['size-4', testing ? 'animate-spin' : '']"/>
        </Button>
        <Button
          v-else
          :aria-label="t('providers.details.testConnection')"
          :data-testid="`connection-test-${connection.id}`"
          :disabled="busy || testing"
          :title="t('providers.details.testConnection')"
          size="sm"
          variant="ghost"
          @click="emit('test', connection.id)"
        >
          <RefreshCw :class="['size-4', testing ? 'animate-spin' : '']"/>
        </Button>
        <Button
          :aria-label="t('common.edit')"
          :data-testid="`connection-edit-${connection.id}`"
          :disabled="busy"
          :title="t('common.edit')"
          size="sm"
          variant="ghost"
          @click="emit('edit', connection.id)"
        >
          <Pencil class="size-4"/>
        </Button>
        <Button
          :aria-label="t('common.delete')"
          :data-testid="`connection-delete-${connection.id}`"
          :disabled="busy"
          :title="t('common.delete')"
          class="text-destructive hover:text-destructive"
          size="sm"
          variant="ghost"
          @click="emit('delete', connection.id)"
        >
          <Trash2 class="size-4"/>
        </Button>
        <Switch
          :aria-label="enabled ? t('providers.details.disableConnection', {name: connection.name}) : t('providers.details.enableConnection', {name: connection.name})"
          :data-testid="`connection-toggle-${connection.id}`"
          :disabled="busy"
          :model-value="connection.isActive"
          @update:model-value="(value: boolean) => emit('toggle', { id: connection.id, enabled: value })"
        />
      </div>
    </div>

    <div v-if="visibleModels.length > 0"
         class="flex flex-wrap items-center gap-1.5 pt-1 border-t border-border/40">
      <Badge
        v-for="model in visibleModels"
        :key="model"
        class="font-mono text-xs"
        variant="outline"
      >
        {{ model }}
      </Badge>
      <Badge v-if="overflowCount > 0" class="text-xs tabular-nums" variant="secondary">
        +{{ overflowCount }} more
      </Badge>
    </div>
  </div>
</template>

<script lang="ts" setup>
import {computed, onMounted, ref, watch} from "vue";
import {useI18n} from "vue-i18n";
import AsyncViewState from "@/components/AsyncViewState.vue";
import CopyButton from "@/components/CopyButton.vue";
import PageHeader from "@/components/PageHeader.vue";
import {Button} from "@/components/ui/button";
import {Input} from "@/components/ui/input";
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet";
import {type UsageInitialState, useUsage} from "@/composables/useUsage";
import type {UsageEntryResponse} from "@/lib/api";

const STATUS_OPTIONS = ["success", "failure", "rate_limited", "timeout"] as const;
const TIME_PRESETS = [
  {key: "1h", durationMs: 60 * 60 * 1000},
  {key: "24h", durationMs: 24 * 60 * 60 * 1000},
  {key: "7d", durationMs: 7 * 24 * 60 * 60 * 1000},
  {key: "30d", durationMs: 30 * 24 * 60 * 60 * 1000},
] as const;

type TimePresetKey = (typeof TIME_PRESETS)[number]["key"];

const props = defineProps<{initialState?: UsageInitialState}>();
const {t} = useI18n();
const {
  entries,
  total,
  summary,
  cost,
  costStatus,
  loading,
  error,
  availability,
  query,
  fetch
} = useUsage(props.initialState);
const provider = ref("");
const model = ref("");
const apiKeyId = ref("");
const status = ref("");
const connectionId = ref("");
const start = ref("");
const end = ref("");
const activePreset = ref<TimePresetKey | null>(null);
const selectedEntry = ref<UsageEntryResponse | null>(null);
const pageSize = 25;
const pageCount = computed(() => Math.max(1, Math.ceil(total.value / pageSize)));
const costValue = computed(() => {
  if (costStatus.value === "no_data" || costStatus.value === "unknown") return null;
  return cost.value?.total_cost_usd ?? null;
});
const errorMessage = computed(() =>
  error.value === "usage_load_failed" ? t("common.error") : error.value,
);
const drawerOpen = computed({
  get: () => selectedEntry.value !== null,
  set: (open: boolean) => {
    if (!open) selectedEntry.value = null;
  },
});

watch(entries, () => {
  selectedEntry.value = null;
});

function toDateTimeLocalValue(date: Date): string {
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function applyPreset(preset: (typeof TIME_PRESETS)[number]) {
  const now = new Date();
  const from = new Date(now.getTime() - preset.durationMs);
  start.value = toDateTimeLocalValue(from);
  end.value = toDateTimeLocalValue(now);
  activePreset.value = preset.key;
  applyFilters();
}

function clearActivePreset() {
  activePreset.value = null;
}

function applyFilters() {
  selectedEntry.value = null;
  const trimmedProvider = provider.value.trim();
  const trimmedModel = model.value.trim();
  const trimmedApiKeyId = apiKeyId.value.trim();
  const trimmedConnectionId = connectionId.value.trim();
  void fetch({
    provider: trimmedProvider || undefined,
    model: trimmedModel || undefined,
    apiKeyId: trimmedApiKeyId || undefined,
    status: status.value || undefined,
    connectionId: trimmedConnectionId || undefined,
    start: start.value ? new Date(start.value).toISOString() : undefined,
    end: end.value ? new Date(end.value).toISOString() : undefined,
    offset: 0,
    limit: pageSize
  });
}

function changePage(offset: number) {
  selectedEntry.value = null;
  void fetch({...query.value, offset, limit: pageSize});
}

function selectEntry(entry: UsageEntryResponse) {
  selectedEntry.value = entry;
}

function currency(value: number | null | undefined) {
  return value == null ? t("usage.noData") : new Intl.NumberFormat(undefined, {
    style: "currency",
    currency: "USD",
    maximumFractionDigits: 4
  }).format(value);
}

function formatOptionalNumber(value: number | null | undefined): string {
  return value == null ? t("usage.detail.notAvailable") : value.toLocaleString();
}

function formatOptionalMs(value: number | null | undefined): string {
  return value == null ? t("usage.detail.notAvailable") : `${value} ms`;
}

function formatOptionalText(value: string | null | undefined): string {
  return value == null || value === "" ? t("usage.detail.notAvailable") : value;
}

if (props.initialState === undefined) onMounted(() => void fetch());
</script>

<template>
  <div class="space-y-6">
    <PageHeader :description="t('usage.description')" :title="t('usage.title')"/>
    <output v-if="availability === 'unavailable'" class="block rounded-lg border bg-muted p-4">
      {{ t("usage.unavailable") }}
    </output>
    <div class="rounded-lg border p-4 space-y-3">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <h2 class="font-medium">{{ t("usage.filters") }}</h2>
        <div class="flex flex-wrap items-center gap-2">
          <span class="text-xs text-muted-foreground">{{ t("usage.presets.label") }}</span>
          <Button
            v-for="preset in TIME_PRESETS"
            :key="preset.key"
            :aria-pressed="activePreset === preset.key"
            :data-preset="preset.key"
            :variant="activePreset === preset.key ? 'default' : 'outline'"
            size="sm"
            type="button"
            @click="applyPreset(preset)"
          >
            {{ t(`usage.presets.${preset.key}`) }}
          </Button>
        </div>
      </div>
      <form class="grid gap-3 md:grid-cols-4" @submit.prevent="applyFilters">
        <div>
          <label class="sr-only" for="usage-provider">{{ t("usage.provider") }}</label>
          <Input id="usage-provider" v-model="provider" :placeholder="t('usage.provider')"/>
        </div>
        <div>
          <label class="sr-only" for="usage-model">{{ t("usage.model") }}</label>
          <Input id="usage-model" v-model="model" :placeholder="t('usage.model')"/>
        </div>
        <div>
          <label class="sr-only" for="usage-api-key">{{ t("usage.apiKey") }}</label>
          <Input id="usage-api-key" v-model="apiKeyId" :placeholder="t('usage.apiKey')"/>
        </div>
        <div>
          <label class="sr-only" for="usage-status">{{ t("usage.status") }}</label>
          <select
            id="usage-status"
            v-model="status"
            class="h-9 w-full rounded-md border bg-background px-3 text-sm"
          >
            <option value="">{{ t("usage.allStatuses") }}</option>
            <option v-for="option in STATUS_OPTIONS" :key="option" :value="option">
              {{ t(`usage.statuses.${option}`) }}
            </option>
          </select>
        </div>
        <label class="text-xs" for="usage-start">
          {{ t("usage.start") }}
          <input
            id="usage-start"
            v-model="start"
            class="h-9 w-full rounded-md border bg-transparent px-3 text-sm"
            type="datetime-local"
            @input="clearActivePreset"
          />
        </label>
        <label class="text-xs" for="usage-end">
          {{ t("usage.end") }}
          <input
            id="usage-end"
            v-model="end"
            class="h-9 w-full rounded-md border bg-transparent px-3 text-sm"
            type="datetime-local"
            @input="clearActivePreset"
          />
        </label>
        <div class="self-end">
          <label class="sr-only" for="usage-connection-id">{{ t("usage.connectionId") }}</label>
          <Input
            id="usage-connection-id"
            v-model="connectionId"
            :placeholder="t('usage.connectionId')"
          />
        </div>
        <Button class="self-end md:justify-self-end" type="submit">
          {{ t("common.search") }}
        </Button>
      </form>
    </div>
    <AsyncViewState
      v-if="availability !== 'unavailable'"
      :error="errorMessage"
      :loading="loading"
      :on-retry="() => fetch()"
    >
      <div class="space-y-6">
        <div v-if="summary" class="grid gap-4 md:grid-cols-4">
          <div class="rounded-lg border p-4"><p class="text-sm text-muted-foreground">
            {{ t("usage.requests") }}</p>
            <p class="text-2xl font-semibold">{{ summary.total_requests }}</p></div>
          <div class="rounded-lg border p-4"><p class="text-sm text-muted-foreground">
            {{ t("usage.tokens") }}</p>
            <p class="text-2xl font-semibold">
              {{ (summary.total_prompt_tokens + summary.total_completion_tokens).toLocaleString() }}</p>
          </div>
          <div class="rounded-lg border p-4"><p class="text-sm text-muted-foreground">
            {{ t("usage.averageLatency") }}</p>
            <p class="text-2xl font-semibold">{{ summary.avg_latency_ms }} ms</p></div>
          <div class="rounded-lg border p-4"><p class="text-sm text-muted-foreground">
            {{ t("usage.totalCost") }}</p>
            <p class="text-2xl font-semibold">{{ currency(costValue) }}</p>
            <p v-if="costStatus === 'partial'" class="text-xs text-muted-foreground">
              {{ t("usage.partialCost", {count: cost?.unknown_cost_entries}) }}</p>
            <p v-else-if="costStatus === 'unknown'" class="text-xs text-muted-foreground">
              {{ t("usage.unknownCost") }}</p></div>
        </div>
        <div class="space-y-3">
      <div class="overflow-x-auto rounded-lg border">
        <table class="w-full text-sm">
          <thead>
          <tr class="border-b text-left">
            <th class="p-3">{{ t("usage.time") }}</th>
            <th class="p-3">{{ t("usage.provider") }}</th>
            <th class="p-3">{{ t("usage.model") }}</th>
            <th class="p-3">{{ t("usage.status") }}</th>
            <th class="p-3">{{ t("usage.tokens") }}</th>
            <th class="p-3">{{ t("usage.cost") }}</th>
            <th class="p-3">{{ t("usage.latency") }}</th>
          </tr>
          </thead>
          <tbody>
          <tr
            v-for="entry in entries"
            :key="entry.request_id"
            :aria-label="t('usage.detail.inspectRow', {id: entry.request_id})"
            class="border-b last:border-0 cursor-pointer transition-colors hover:bg-muted/50 focus-visible:bg-muted/50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
            tabindex="0"
            @click="selectEntry(entry)"
            @keydown.enter.prevent="selectEntry(entry)"
            @keydown.space.prevent="selectEntry(entry)"
          >
            <td class="p-3">{{ new Date(entry.timestamp).toLocaleString() }}</td>
            <td class="p-3">{{ entry.provider }}</td>
            <td class="p-3">{{ entry.model }}</td>
            <td class="p-3">{{ entry.status }}</td>
            <td class="p-3">
              {{ ((entry.tokens_prompt ?? 0) + (entry.tokens_completion ?? 0)).toLocaleString() }}
            </td>
            <td class="p-3">{{ currency(entry.cost_usd) }}</td>
            <td class="p-3">{{ entry.latency_ms }} ms</td>
          </tr>
          <tr v-if="entries.length === 0">
            <td class="p-8 text-center text-muted-foreground" colspan="7">{{
                t("usage.noData")
              }}
            </td>
          </tr>
          </tbody>
        </table>
      </div>
      <div class="flex items-center justify-between text-sm">
        <span aria-atomic="true" aria-live="polite" role="status">{{ t("usage.totalEntries", {count: total}) }}</span>
        <div class="flex gap-2">
          <Button :disabled="(query.offset ?? 0) === 0" type="button" variant="outline"
                  @click="changePage(Math.max(0, (query.offset ?? 0) - pageSize))">
            {{ t("common.previous") }}
          </Button>
          <span class="px-2 py-2">{{
              t("usage.page", {
                current: Math.floor((query.offset ?? 0) / pageSize) + 1,
                total: pageCount
              })
            }}</span>
          <Button :disabled="(query.offset ?? 0) + pageSize >= total" type="button"
                  variant="outline"
                  @click="changePage((query.offset ?? 0) + pageSize)">{{ t("common.next") }}
          </Button>
        </div>
      </div>
    </div>
    <div v-if="cost && costStatus !== 'no_data'" class="grid gap-4 md:grid-cols-2">
      <section class="rounded-lg border p-4"><h2 class="mb-3 font-medium">{{
          t("usage.byProvider")
        }}</h2>
        <p v-for="[name, value] in Object.entries(cost.by_provider)" :key="name"
           class="flex justify-between border-b py-2 last:border-0"><span>{{
            name
          }}</span><span>{{ currency(value) }}</span></p>
        <p v-if="!Object.keys(cost.by_provider).length" class="text-sm text-muted-foreground">
          {{ t("usage.noData") }}</p></section>
      <section class="rounded-lg border p-4"><h2 class="mb-3 font-medium">{{
          t("usage.byModel")
        }}</h2>
        <p v-for="[name, value] in Object.entries(cost.by_model)" :key="name"
           class="flex justify-between border-b py-2 last:border-0"><span>{{
            name
          }}</span><span>{{ currency(value) }}</span></p>
        <p v-if="!Object.keys(cost.by_model).length" class="text-sm text-muted-foreground">
          {{ t("usage.noData") }}</p></section>
        </div>
      </div>
    </AsyncViewState>

    <Sheet v-model:open="drawerOpen">
      <SheetContent v-if="selectedEntry" class="overflow-y-auto sm:max-w-lg" side="right">
        <SheetHeader>
          <SheetTitle>{{ t("usage.detail.title") }}</SheetTitle>
          <SheetDescription>{{ t("usage.detail.description") }}</SheetDescription>
        </SheetHeader>
        <div class="space-y-6 px-4 pb-6 text-sm">
          <div class="rounded-lg border p-3 space-y-1">
            <p class="text-xs text-muted-foreground">{{ t("usage.detail.requestId") }}</p>
            <div class="flex items-center justify-between gap-2">
              <code class="font-mono text-xs break-all">{{ selectedEntry.request_id }}</code>
              <CopyButton :value="selectedEntry.request_id" size="icon" variant="ghost"/>
            </div>
          </div>

          <dl class="grid grid-cols-2 gap-3 rounded-lg border p-3">
            <div>
              <dt class="text-xs text-muted-foreground">{{ t("usage.provider") }}</dt>
              <dd class="font-medium">{{ selectedEntry.provider }}</dd>
            </div>
            <div>
              <dt class="text-xs text-muted-foreground">{{ t("usage.model") }}</dt>
              <dd class="font-medium break-all">{{ selectedEntry.model }}</dd>
            </div>
            <div>
              <dt class="text-xs text-muted-foreground">{{ t("usage.status") }}</dt>
              <dd class="font-medium">{{ selectedEntry.status }}</dd>
            </div>
            <div>
              <dt class="text-xs text-muted-foreground">{{ t("usage.cost") }}</dt>
              <dd class="font-medium">{{ currency(selectedEntry.cost_usd) }}</dd>
            </div>
            <div class="col-span-2">
              <dt class="text-xs text-muted-foreground">{{ t("usage.time") }}</dt>
              <dd class="font-medium">{{ new Date(selectedEntry.timestamp).toLocaleString() }}</dd>
            </div>
          </dl>

          <section class="space-y-2">
            <h3 class="font-medium">{{ t("usage.detail.timing") }}</h3>
            <dl class="grid grid-cols-2 gap-3 rounded-lg border p-3">
              <div>
                <dt class="text-xs text-muted-foreground">{{ t("usage.detail.ttft") }}</dt>
                <dd class="font-medium">{{ formatOptionalMs(selectedEntry.ttft_ms) }}</dd>
              </div>
              <div>
                <dt class="text-xs text-muted-foreground">{{ t("usage.detail.latency") }}</dt>
                <dd class="font-medium">{{ selectedEntry.latency_ms }} ms</dd>
              </div>
            </dl>
          </section>

          <section class="space-y-2">
            <h3 class="font-medium">{{ t("usage.detail.tokens") }}</h3>
            <dl class="space-y-2 rounded-lg border p-3">
              <div class="flex justify-between gap-4">
                <dt class="text-muted-foreground">{{ t("usage.detail.tokensPrompt") }}</dt>
                <dd class="font-medium">{{ formatOptionalNumber(selectedEntry.tokens_prompt) }}</dd>
              </div>
              <div class="flex justify-between gap-4">
                <dt class="text-muted-foreground">{{ t("usage.detail.tokensCompletion") }}</dt>
                <dd class="font-medium">
                  {{ formatOptionalNumber(selectedEntry.tokens_completion) }}
                </dd>
              </div>
              <div class="flex justify-between gap-4">
                <dt class="text-muted-foreground">{{ t("usage.detail.tokensCacheRead") }}</dt>
                <dd class="font-medium">
                  {{ formatOptionalNumber(selectedEntry.tokens_cache_read) }}
                </dd>
              </div>
              <div class="flex justify-between gap-4">
                <dt class="text-muted-foreground">{{ t("usage.detail.tokensCacheCreation") }}</dt>
                <dd class="font-medium">
                  {{ formatOptionalNumber(selectedEntry.tokens_cache_creation) }}
                </dd>
              </div>
              <div class="flex justify-between gap-4">
                <dt class="text-muted-foreground">{{ t("usage.detail.tokensReasoning") }}</dt>
                <dd class="font-medium">
                  {{ formatOptionalNumber(selectedEntry.tokens_reasoning) }}
                </dd>
              </div>
            </dl>
          </section>

          <section class="space-y-2">
            <h3 class="font-medium">{{ t("usage.detail.metadata") }}</h3>
            <dl class="space-y-2 rounded-lg border p-3">
              <div class="flex justify-between gap-4">
                <dt class="text-muted-foreground">{{ t("usage.detail.requestedTier") }}</dt>
                <dd class="font-medium">{{ formatOptionalText(selectedEntry.requested_tier) }}</dd>
              </div>
              <div class="flex justify-between gap-4">
                <dt class="text-muted-foreground">{{ t("usage.detail.apiKeyId") }}</dt>
                <dd class="font-mono text-xs break-all">
                  {{ formatOptionalText(selectedEntry.api_key_id) }}
                </dd>
              </div>
              <div class="flex justify-between gap-4">
                <dt class="text-muted-foreground">{{ t("usage.detail.connectionId") }}</dt>
                <dd class="font-mono text-xs break-all">
                  {{ formatOptionalText(selectedEntry.connection_id) }}
                </dd>
              </div>
            </dl>
          </section>
        </div>
      </SheetContent>
    </Sheet>
  </div>
</template>

<script lang="ts" setup>
/**
 * ProviderCatalogCard — compact, scannable card for a `ProviderKind` in
 * the catalog view.
 *
 * Clicking anywhere on the card navigates to `/providers/:kind`
 * (`ProviderDetailsView`) via a stretched link. When the provider
 * has at least one configured connection, an independent enable/disable
 * `Switch` is rendered in the footer above the stretched link (`z-10`) so
 * toggling never nests interactive controls inside `<a>` or triggers
 * navigation.
 *
 * Footer badges surface:
 *   - Total connection count (or linked Codex account count)
 *   - Failed connection count when > 0 (unhealthy / expired / OAuth error)
 *   - Disabled indicator when all connections for the provider are inactive
 */

import {Link as InertiaLink} from "@inertiajs/vue3";
import {AlertCircle, ChevronRight, PauseCircle} from "@lucide/vue";
import {computed} from "vue";
import {useI18n} from "vue-i18n";
import {RouterLink} from "vue-router";
import ProviderIcon from "@/components/ProviderIcon.vue";
import {Badge} from "@/components/ui/badge";
import {Card} from "@/components/ui/card";
import {Switch} from "@/components/ui/switch";
import type {ProviderCatalogItem} from "@/composables/useProviderCatalog";
import type {CodexAccountsResponse} from "@/lib/api";

const props = defineProps<{
  codexAccounts?: CodexAccountsResponse | null;
  codexAccountsLoading?: boolean;
  item: ProviderCatalogItem;
  inertiaPage?: boolean;
  toggling?: boolean;
}>();

const emit = defineEmits<{
  toggle: [payload: { kind: ProviderCatalogItem["kind"]; enabled: boolean }];
}>();

const {t} = useI18n();

const name = computed(() =>
  props.item.displayNameKey ? t(props.item.displayNameKey) : props.item.label,
);
const catalogKey = computed(() => props.item.catalogKey ?? props.item.kind);
const description = computed(() =>
  props.item.descriptionKey ? t(props.item.descriptionKey) : props.item.label,
);
const isCodex = computed(() => props.item.kind === "openai-codex");

const codexAccountCount = computed(() =>
  isCodex.value && props.codexAccounts?.enabled
    ? props.codexAccounts.accounts.length
    : null,
);

const codexFailedCount = computed(() => {
  if (!isCodex.value || !props.codexAccounts?.enabled) return 0;
  const now = Date.now();
  return props.codexAccounts.accounts.filter(
    (account) => account.expiresAt !== undefined && account.expiresAt * 1000 <= now,
  ).length;
});

const showProviderToggle = computed(
  () =>
    !isCodex.value &&
    props.item.kind !== "azure-openai" &&
    props.item.connectionCount > 0,
);

const toggleAriaLabel = computed(() =>
  props.item.hasActiveConnections
    ? t("providers.catalog.disableProvider", {name: name.value})
    : t("providers.catalog.enableProvider", {name: name.value}),
);

const linkComponent = computed(() => props.inertiaPage ? InertiaLink : RouterLink);
const detailLink = computed(() => props.inertiaPage
  ? {href: `/dashboard/providers/${props.item.kind}`}
  : {to: `/providers/${props.item.kind}`});
</script>

<template>
  <Card
    :class="[
      'group relative flex flex-col justify-between transition-colors hover:border-primary/40 hover:bg-muted/30',
      !isCodex && item.allDisabled ? 'opacity-65 hover:opacity-90' : '',
    ]"
    :data-testid="`provider-card-${catalogKey}`"
  >
    <component
      :is="linkComponent"
      :data-testid="`provider-card-link-${catalogKey}`"
      v-bind="detailLink"
      class="block flex-1 p-4 pb-3 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring rounded-t-xl after:absolute after:inset-0 after:content-['']"
    >
      <div class="flex items-start gap-3 min-w-0">
        <div class="size-9 rounded-lg bg-primary/10 flex items-center justify-center shrink-0">
          <ProviderIcon
            :decorative="true"
            :height="20"
            :icon-key="item.iconKey"
            :kind="item.kind"
            :width="20"
            class="text-primary"
            loading="lazy"
          />
        </div>
        <div class="min-w-0 flex-1">
          <h3 class="text-sm font-semibold leading-snug tracking-tight truncate">
            {{ name }}
          </h3>
          <p class="text-xs text-muted-foreground mt-0.5 line-clamp-2">
            {{ description }}
          </p>
        </div>
      </div>
    </component>

    <div class="flex items-center justify-between gap-2 px-4 py-2.5 border-t border-border/50">
      <div class="flex items-center gap-1.5 flex-wrap min-w-0 pointer-events-none">
        <template v-if="isCodex">
          <Badge v-if="codexAccountsLoading" class="text-xs" variant="secondary">
            {{ t('providers.catalog.codexChecking') }}
          </Badge>
          <Badge v-else-if="codexAccountCount === null" class="text-xs" variant="secondary">
            {{ t('providers.catalog.codexUnavailable') }}
          </Badge>
          <span
            v-else-if="codexAccountCount === 0"
            class="text-xs text-muted-foreground"
          >
            {{ t('providers.catalog.notConfigured') }}
          </span>
          <template v-else>
            <Badge
              :data-testid="`provider-card-connections-${item.kind}`"
              class="text-xs tabular-nums gap-1.5"
              variant="secondary"
            >
              <span aria-hidden="true" class="size-1.5 rounded-full bg-chart-2"/>
              {{ t('providers.catalog.connectionsCount', codexAccountCount) }}
            </Badge>
            <Badge
              v-if="codexFailedCount > 0"
              :data-testid="`provider-card-failed-${item.kind}`"
              class="text-xs tabular-nums gap-1"
              variant="destructive"
            >
              <AlertCircle aria-hidden="true" class="size-3"/>
              {{ t('providers.catalog.failedCount', codexFailedCount) }}
            </Badge>
          </template>
        </template>

        <template v-else>
          <span
            v-if="item.connectionCount === 0"
            class="text-xs text-muted-foreground"
          >
            {{ t('providers.catalog.notConfigured') }}
          </span>
          <template v-else>
            <Badge
              v-if="item.allDisabled"
              :data-testid="`provider-card-disabled-${catalogKey}`"
              class="text-xs gap-1"
              variant="secondary"
            >
              <PauseCircle aria-hidden="true" class="size-3"/>
              {{ t('providers.catalog.disabled') }}
            </Badge>
            <Badge
              :data-testid="`provider-card-connections-${catalogKey}`"
              :variant="item.allDisabled ? 'outline' : 'secondary'"
              class="text-xs tabular-nums gap-1.5"
            >
              <span
                v-if="!item.allDisabled"
                aria-hidden="true"
                class="size-1.5 rounded-full bg-chart-2"
              />
              {{ t('providers.catalog.connectionsCount', item.connectionCount) }}
            </Badge>
            <Badge
              v-if="item.failedConnectionCount > 0"
              :data-testid="`provider-card-failed-${catalogKey}`"
              class="text-xs tabular-nums gap-1"
              variant="destructive"
            >
              <AlertCircle aria-hidden="true" class="size-3"/>
              {{ t('providers.catalog.failedCount', item.failedConnectionCount) }}
            </Badge>
          </template>
        </template>
      </div>

      <div v-if="showProviderToggle" class="relative z-10 flex items-center shrink-0">
        <Switch
          :aria-label="toggleAriaLabel"
          :data-testid="`provider-card-toggle-${catalogKey}`"
          :disabled="toggling"
          :model-value="item.hasActiveConnections"
          @update:model-value="(enabled: boolean) => emit('toggle', { kind: item.kind, enabled })"
        />
      </div>
      <ChevronRight
        v-else
        aria-hidden="true"
        class="size-4 text-muted-foreground/50 shrink-0 transition-transform group-hover:translate-x-0.5 pointer-events-none"
      />
    </div>
  </Card>
</template>

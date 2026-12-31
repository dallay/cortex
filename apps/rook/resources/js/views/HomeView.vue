<script lang="ts" setup>
import {Link as InertiaLink} from "@inertiajs/vue3";
import {Activity, AlertCircle, CheckCircle2, CircleDot, Globe, Key, TrendingUp,} from "@lucide/vue";
import {computed, onMounted, unref} from "vue";
import {useI18n} from "vue-i18n";
import {RouterLink} from "vue-router";
import BrandBanner from "@/components/BrandBanner.vue";
import ErrorBanner from "@/components/ErrorBanner.vue";
import {Skeleton} from "@/components/ui/skeleton";
import {useHealth} from "@/composables/useHealth";
import {type HomeMetricsInitialState, useHomeMetrics} from "@/composables/useHomeMetrics";
import type {HealthResponse} from "@/lib/api";

const props = withDefaults(defineProps<{
  initialHealth?: HealthResponse | null;
  initialMetrics?: HomeMetricsInitialState;
  inertiaPage?: boolean;
}>(), {
  inertiaPage: false,
});
const {t} = useI18n();
const linkComponent = computed(() => props.inertiaPage ? InertiaLink : RouterLink);
const dashboardLink = (path: string) => props.inertiaPage
  ? {href: `/dashboard${path}`}
  : {to: path};
const {
  apiKeyCount,
  usage,
  cost,
  loading: metricsLoading,
  error: metricsError,
  fetch: fetchMetrics,
} = useHomeMetrics(props.initialMetrics);
if (props.initialMetrics === undefined) onMounted(() => void fetchMetrics());
const displayedCost = () => {
  if (!cost.value) return null;
  const totalEntries = cost.value.known_cost_entries + cost.value.unknown_cost_entries;
  if (totalEntries === 0) return new Intl.NumberFormat(undefined, {
    style: "currency",
    currency: "USD",
    maximumFractionDigits: 4
  }).format(0);
  if (cost.value.known_cost_entries === 0) return null;
  const formatted = new Intl.NumberFormat(undefined, {
    style: "currency",
    currency: "USD",
    maximumFractionDigits: 4
  }).format(cost.value.total_cost_usd);
  return cost.value.unknown_cost_entries > 0 ? `${formatted} (${t("home.costPartial")})` : formatted;
};
const metricValue = (value: number | null | undefined) => value == null ? t("home.metricUnavailable") : value.toLocaleString();

const {
  data: health,
  loading,
  error,
  fetch: fetchHealth,
  averageLatency,
  healthyProviders,
} = useHealth(props.initialHealth);

const systemStatusLabel = computed(() => {
  const currentHealth = unref(health);
  if (!currentHealth?.status) {
    return unref(loading) ? "..." : t("home.metricUnavailable");
  }
  switch (currentHealth.status) {
    case "healthy":
      return t("home.status.healthy");
    case "degraded":
      return t("home.status.degraded");
    case "no_providers_configured":
      return t("home.status.no_providers_configured");
  }
});

function retryHome() {
  return Promise.all([fetchHealth(), fetchMetrics()]);
}
</script>

<template>
  <div class="space-y-6">
    <!-- Brand Banner -->
    <BrandBanner/>

    <!-- Page Header -->
    <div>
      <h1 class="text-2xl font-semibold tracking-tight">{{ t('home.title') }}</h1>
      <p class="text-muted-foreground">{{ t('home.subtitle') }}</p>
    </div>

    <!-- Error States -->
    <ErrorBanner v-if="error" :message="error" :on-retry="retryHome"/>
    <ErrorBanner
      v-else-if="metricsError"
      :message="t('home.metricsLoadFailed', { error: metricsError })"
      :on-retry="fetchMetrics"
      data-testid="home-metrics-error"
    />

    <!-- Loading announcement -->
    <span
      aria-atomic="true"
      aria-live="polite"
      class="sr-only"
      data-testid="home-loading-status"
      role="status"
    >
      {{ loading || metricsLoading ? t('common.loading') : '' }}
    </span>

    <!-- Stats Grid -->
    <div :aria-busy="loading || metricsLoading" class="grid gap-4 md:grid-cols-2 lg:grid-cols-4" data-testid="home-stats-grid">
      <div class="rounded-lg border bg-card p-4">
        <div class="flex items-center gap-3">
          <div class="p-2 rounded-lg bg-primary/10">
            <Activity class="h-5 w-5 text-primary"/>
          </div>
          <div>
            <p class="text-sm text-muted-foreground">{{ t('home.systemStatus') }}</p>
            <Skeleton v-if="loading" class="mt-1 h-7 w-24" data-testid="home-health-skeleton"/>
            <div v-else class="flex items-center gap-1.5">
              <CheckCircle2 v-if="health?.status === 'healthy'" class="h-4 w-4 text-green-500"/>
              <AlertCircle v-else-if="health?.status === 'degraded'"
                           class="h-4 w-4 text-yellow-500"/>
              <span class="text-lg font-semibold">
                {{ systemStatusLabel }}
              </span>
            </div>
          </div>
        </div>
      </div>

      <div class="rounded-lg border bg-card p-4">
        <div class="flex items-center gap-3">
          <div class="p-2 rounded-lg bg-green-500/10">
            <Globe class="h-5 w-5 text-green-500"/>
          </div>
          <div>
            <p class="text-sm text-muted-foreground">{{ t('home.activeProviders') }}</p>
            <Skeleton v-if="loading" class="mt-1 h-8 w-16" data-testid="home-health-skeleton"/>
            <p v-else class="text-2xl font-semibold">
              {{
                health ? metricValue(healthyProviders.length) : t('home.metricUnavailable')
              }}
              <span v-if="health" class="text-sm font-normal text-muted-foreground">
                / {{ metricValue(health.providers.length) }}
              </span>
            </p>
          </div>
        </div>
      </div>

      <div class="rounded-lg border bg-card p-4">
        <div class="flex items-center gap-3">
          <div class="p-2 rounded-lg bg-blue-500/10">
            <TrendingUp class="h-5 w-5 text-blue-500"/>
          </div>
          <div>
            <p class="text-sm text-muted-foreground">{{ t('home.avgLatency') }}</p>
            <Skeleton v-if="loading" class="mt-1 h-8 w-20" data-testid="home-health-skeleton"/>
            <p v-else class="text-2xl font-semibold">
              {{ metricValue(averageLatency) }}
              <span v-if="averageLatency != null" class="text-sm font-normal text-muted-foreground">ms</span>
            </p>
          </div>
        </div>
      </div>

      <div class="rounded-lg border bg-card p-4">
        <div class="flex items-center gap-3">
          <div class="p-2 rounded-lg bg-yellow-500/10">
            <Key class="h-5 w-5 text-yellow-500"/>
          </div>
          <div>
            <p class="text-sm text-muted-foreground">{{ t('home.apiKeys') }}</p>
            <Skeleton v-if="metricsLoading" class="mt-1 h-8 w-16" data-testid="home-metric-skeleton"/>
            <p v-else class="text-2xl font-semibold">{{ metricValue(apiKeyCount) }}</p>
          </div>
        </div>
      </div>
    </div>

    <section :aria-busy="metricsLoading" :aria-label="t('home.usageSummary')" class="grid gap-4 md:grid-cols-3">
      <div class="rounded-lg border bg-card p-4"><p class="text-sm text-muted-foreground">
        {{ t('home.requests24h') }}</p>
        <Skeleton v-if="metricsLoading" class="mt-1 h-8 w-20" data-testid="home-metric-skeleton"/>
        <p v-else class="text-2xl font-semibold">{{ metricValue(usage?.total_requests) }}</p></div>
      <div class="rounded-lg border bg-card p-4"><p class="text-sm text-muted-foreground">
        {{ t('home.tokens24h') }}</p>
        <Skeleton v-if="metricsLoading" class="mt-1 h-8 w-24" data-testid="home-metric-skeleton"/>
        <p v-else class="text-2xl font-semibold">{{
            metricValue(usage ? usage.total_prompt_tokens + usage.total_completion_tokens : null)
          }}</p></div>
      <div class="rounded-lg border bg-card p-4"><p class="text-sm text-muted-foreground">
        {{ t('home.cost7d') }}</p>
        <Skeleton v-if="metricsLoading" class="mt-1 h-8 w-24" data-testid="home-metric-skeleton"/>
        <p v-else class="text-2xl font-semibold">{{ displayedCost() ?? t('home.costUnknown') }}</p></div>
    </section>

    <!-- Quick Actions -->
    <div class="grid gap-4 md:grid-cols-3">
      <component
        :is="linkComponent"
        class="rounded-lg border bg-card p-4 hover:bg-muted/30 transition-colors group"
        v-bind="dashboardLink('/endpoints')"
      >
        <CircleDot class="h-6 w-6 text-primary mb-2"/>
        <h3 class="font-medium mb-1">{{ t('home.viewEndpoints') }}</h3>
        <p class="text-sm text-muted-foreground">{{ t('home.viewEndpointsDescription') }}</p>
      </component>

      <component
        :is="linkComponent"
        class="rounded-lg border bg-card p-4 hover:bg-muted/30 transition-colors group"
        v-bind="dashboardLink('/api-keys')"
      >
        <Key class="h-6 w-6 text-primary mb-2"/>
        <h3 class="font-medium mb-1">{{ t('home.manageKeys') }}</h3>
        <p class="text-sm text-muted-foreground">{{ t('home.manageKeysDescription') }}</p>
      </component>

      <component
        :is="linkComponent"
        class="rounded-lg border bg-card p-4 hover:bg-muted/30 transition-colors group"
        v-bind="dashboardLink('/providers')"
      >
        <Globe class="h-6 w-6 text-primary mb-2"/>
        <h3 class="font-medium mb-1">{{ t('home.viewProviders') }}</h3>
        <p class="text-sm text-muted-foreground">{{ t('home.viewProvidersDescription') }}</p>
      </component>
    </div>

    <!-- Provider Status -->
    <div v-if="health?.providers.length" class="rounded-lg border">
      <div class="px-4 py-3 border-b">
        <h2 class="font-medium">{{ t('home.providerStatus') }}</h2>
      </div>
      <div class="divide-y">
        <div
          v-for="provider in health.providers"
          :key="provider.id"
          class="px-4 py-3 flex items-center justify-between"
        >
          <div class="flex items-center gap-3">
            <CheckCircle2 v-if="provider.healthy" class="h-4 w-4 text-green-500"/>
            <AlertCircle v-else class="h-4 w-4 text-destructive"/>
            <span class="font-mono text-sm">{{ provider.id }}</span>
          </div>
          <div class="flex items-center gap-4 text-sm text-muted-foreground">
            <span v-if="provider.latency_ms">{{ provider.latency_ms }}ms</span>
            <span v-if="provider.last_error"
                  class="text-destructive text-xs max-w-[200px] truncate">
              {{ provider.last_error }}
            </span>
          </div>
        </div>
      </div>
    </div>

    <!-- Empty State -->
    <div v-if="!loading && !error && health?.status === 'no_providers_configured'"
         class="rounded-lg border border-dashed p-8 text-center">
      <Globe class="h-12 w-12 mx-auto text-muted-foreground mb-4"/>
      <h3 class="font-medium mb-2">{{ t('home.noProvidersTitle') }}</h3>
      <p class="text-sm text-muted-foreground mb-4">{{ t('home.noProvidersDescription') }}</p>
      <component
        :is="linkComponent"
        class="inline-flex items-center gap-2 px-4 py-2 bg-primary text-primary-foreground rounded-md hover:bg-primary/90 transition-colors"
        v-bind="dashboardLink('/providers')"
      >
        {{ t('providers.add') }}
      </component>
    </div>
  </div>
</template>

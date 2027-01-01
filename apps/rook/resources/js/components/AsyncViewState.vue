<script lang="ts" setup>
import type {Component} from "vue";
import {useI18n} from "vue-i18n";
import EmptyState from "@/components/EmptyState.vue";
import ErrorBanner from "@/components/ErrorBanner.vue";
import LoadingState from "@/components/LoadingState.vue";
import {Skeleton} from "@/components/ui/skeleton";

withDefaults(defineProps<{
  loading: boolean;
  error?: string | null;
  empty?: boolean;
  onRetry?: () => unknown;
  loadingMode?: "spinner" | "skeleton";
  loadingMessage?: string;
  emptyTitle?: string;
  emptyDescription?: string;
  emptyIcon?: Component | null;
  retryTestId?: string;
}>(), {
  error: null,
  empty: false,
  loadingMode: "spinner",
  retryTestId: "error-banner-retry",
});

const {t} = useI18n();
</script>

<template>
  <ErrorBanner
    v-if="error"
    :message="error"
    :on-retry="onRetry"
    :retry-test-id="retryTestId"
    :retrying="loading"
  />
  <template v-else-if="loading">
    <slot v-if="$slots.loading" name="loading"/>
    <div
      v-else-if="loadingMode === 'skeleton'"
      aria-atomic="true"
      aria-busy="true"
      aria-live="polite"
      class="space-y-3"
      data-testid="async-view-skeleton"
      role="status"
    >
      <span class="sr-only">{{ loadingMessage ?? t('common.loading') }}</span>
      <Skeleton class="h-10 w-full"/>
      <Skeleton class="h-10 w-full"/>
      <Skeleton class="h-10 w-3/4"/>
    </div>
    <LoadingState v-else :message="loadingMessage ?? t('common.loading')"/>
  </template>
  <template v-else-if="empty">
    <slot v-if="$slots.empty" name="empty"/>
    <EmptyState
      v-else-if="emptyTitle"
      :description="emptyDescription"
      :icon="emptyIcon"
      :title="emptyTitle"
    />
  </template>
  <slot v-else/>
</template>

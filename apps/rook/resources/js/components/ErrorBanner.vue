<script lang="ts" setup>
import {AlertCircle} from "@lucide/vue";
import {computed, ref} from "vue";
import {useI18n} from "vue-i18n";
import {Alert, AlertDescription} from "@/components/ui/alert";

const props = withDefaults(defineProps<{
  message: string;
  onRetry?: () => unknown;
  onDismiss?: () => void;
  retrying?: boolean;
  retryTestId?: string;
}>(), {
  retrying: false,
  retryTestId: "error-banner-retry",
});

const {t} = useI18n();
const isPending = ref(false);
const isRetrying = computed(() => props.retrying || isPending.value);

async function handleRetry() {
  if (!props.onRetry || isRetrying.value) return;
  isPending.value = true;
  try {
    await props.onRetry();
  } finally {
    isPending.value = false;
  }
}
</script>

<template>
  <Alert class="mb-4" variant="destructive">
    <AlertCircle class="h-4 w-4"/>
    <AlertDescription class="flex items-center justify-between gap-3">
      <span>{{ message }}</span>
      <slot v-if="$slots.default"/>
      <div v-else-if="onRetry || onDismiss" class="flex shrink-0 items-center gap-3">
        <button
          v-if="onRetry"
          :data-testid="retryTestId"
          :disabled="isRetrying"
          class="shrink-0 text-xs underline cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
          type="button"
          @click="handleRetry"
        >
          {{ t("common.retry") }}
        </button>
        <button
          v-if="onDismiss"
          class="shrink-0 text-xs underline cursor-pointer"
          data-testid="error-banner-dismiss"
          type="button"
          @click="onDismiss()"
        >
          {{ t("common.dismiss") }}
        </button>
      </div>
    </AlertDescription>
  </Alert>
</template>

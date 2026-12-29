<script lang="ts" setup>
import {AlertCircle} from "@lucide/vue";
import {useI18n} from "vue-i18n";
import {Alert, AlertDescription} from "@/components/ui/alert";

defineProps<{
  message: string;
  onRetry?: () => void;
  onDismiss?: () => void;
}>();

const {t} = useI18n();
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
          class="shrink-0 text-xs underline cursor-pointer"
          data-testid="error-banner-retry"
          type="button"
          @click="onRetry()"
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

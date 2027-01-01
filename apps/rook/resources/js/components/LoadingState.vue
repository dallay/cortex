<script lang="ts" setup>
import {Loader2} from "@lucide/vue";
import {useI18n} from "vue-i18n";

defineProps<{
  message?: string;
}>();

const {t} = useI18n();
</script>

<template>
  <div
    aria-atomic="true"
    aria-live="polite"
    class="flex flex-col items-center justify-center py-12"
    role="status"
  >
    <Loader2 aria-hidden="true" class="h-8 w-8 animate-spin text-muted-foreground mb-4"/>
    <p v-if="message" class="text-sm text-muted-foreground">
      {{ message }}
    </p>
    <span v-else class="sr-only">
      {{ t("common.loading") }}
    </span>
  </div>
</template>

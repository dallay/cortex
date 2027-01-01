<script lang="ts" setup>
import {Check, Copy} from "@lucide/vue";
import {computed, onBeforeUnmount, ref} from "vue";
import {Button} from "@/components/ui/button";

const props = withDefaults(
  defineProps<{
    value?: string;
    text?: string;
    copyLabel?: string;
    copiedLabel?: string;
    variant?: "default" | "ghost" | "outline";
    size?: "default" | "sm" | "lg" | "icon";
  }>(),
  {
    value: undefined,
    text: undefined,
  },
);

const copied = ref(false);
let resetTimer: ReturnType<typeof setTimeout> | null = null;

const copyValue = computed(() => props.value ?? props.text ?? "");
const copiedAnnouncement = computed(() =>
  copied.value ? (props.copiedLabel ?? "Copied") : "",
);

function markCopied() {
  copied.value = true;
  if (resetTimer !== null) {
    clearTimeout(resetTimer);
  }
  resetTimer = setTimeout(() => {
    copied.value = false;
    resetTimer = null;
  }, 2000);
}

onBeforeUnmount(() => {
  if (resetTimer !== null) {
    clearTimeout(resetTimer);
  }
});

const copyToClipboard = async () => {
  const text = copyValue.value;
  if (!text) return;

  // navigator.clipboard requires HTTPS or localhost
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      markCopied();
      return;
    } catch {
      // Fall through to fallback
    }
  }

  // DOM fallback for non-HTTPS or older browsers
  try {
    const textarea = document.createElement("textarea");
    textarea.value = text;
    textarea.style.position = "fixed";
    textarea.style.opacity = "0";
    document.body.appendChild(textarea);
    textarea.select();
    document.execCommand("copy");
    textarea.remove();
    markCopied();
  } catch (err) {
    console.error("Failed to copy:", err);
  }
};
</script>

<template>
  <Button
    :aria-label="copied ? (copiedLabel ?? 'Copied') : (copyLabel ?? 'Copy to clipboard')"
    :size="size || 'icon'"
    :variant="variant || 'ghost'"
    @click="copyToClipboard"
  >
    <Check v-if="copied" aria-hidden="true" class="h-4 w-4 text-green-600"/>
    <Copy v-else aria-hidden="true" class="h-4 w-4"/>
    <span aria-atomic="true" aria-live="polite" class="sr-only" role="status">
      {{ copiedAnnouncement }}
    </span>
  </Button>
</template>

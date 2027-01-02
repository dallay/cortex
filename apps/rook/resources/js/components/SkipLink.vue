<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";

const props = withDefaults(
	defineProps<{
		target?: string;
		label?: string;
	}>(),
	{
		target: "#main-content",
		label: undefined,
	},
);

const { t } = useI18n();
const linkLabel = computed(() => props.label ?? t("common.skipToMainContent"));

function focusTarget() {
	if (!props.target.startsWith("#")) return;
	const targetEl = document.getElementById(props.target.slice(1));
	if (targetEl instanceof HTMLElement) {
		targetEl.focus();
	}
}
</script>

<template>
	<a
		:href="props.target"
		class="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 focus:rounded-md focus:bg-background focus:px-4 focus:py-2 focus:text-sm focus:font-medium focus:text-foreground focus:shadow-md focus:ring-2 focus:ring-ring focus:ring-offset-2 focus:ring-offset-background focus-visible:outline-none"
		@click="focusTarget"
	>
		{{ linkLabel }}
	</a>
</template>

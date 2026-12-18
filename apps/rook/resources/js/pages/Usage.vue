<script setup lang="ts">
import {Head, usePage} from "@inertiajs/vue3";
import {useI18n} from "vue-i18n";
import type {UsageInitialState} from "@/composables/useUsage";
import InertiaLayout from "@/layouts/InertiaLayout.vue";
import UsageView from "@/views/UsageView.vue";

interface UsagePageProps extends Record<string, unknown> {
	usage: UsageInitialState;
}

const page = usePage<UsagePageProps>();
const {t} = useI18n();
</script>

<template>
	<Head :title="t('usage.title')" />
	<InertiaLayout>
		<UsageView :initial-state="page.props.usage" />
	</InertiaLayout>
</template>
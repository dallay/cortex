<script setup lang="ts">
import {Head, usePage} from "@inertiajs/vue3";
import {computed} from "vue";
import {useI18n} from "vue-i18n";
import InertiaLayout from "@/layouts/InertiaLayout.vue";
import type {HealthResponse, UsageCostResponse, UsageSummaryResponse} from "@/lib/api";
import HomeView from "@/views/HomeView.vue";

interface HomePageProps extends Record<string, unknown> {
	health: HealthResponse | null;
	apiKeyCount: number | null;
	usage: UsageSummaryResponse | null;
	cost: UsageCostResponse | null;
}

const page = usePage<HomePageProps>();
const {t} = useI18n();
const initialMetrics = computed(() => ({
	apiKeyCount: page.props.apiKeyCount,
	usage: page.props.usage,
	cost: page.props.cost,
}));
</script>

<template>
	<Head :title="t('home.title')" />
	<InertiaLayout>
		<HomeView
			:initial-health="page.props.health"
			:initial-metrics="initialMetrics"
			:inertia-page="true"
		/>
	</InertiaLayout>
</template>
<script setup lang="ts">
import { usePage } from "@inertiajs/vue3";
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import DashboardShell from "@/layouts/DashboardShell.vue";

interface SharedPageProps extends Record<string, unknown> {
	auth?: { username: string | null };
}

const page = usePage<SharedPageProps>();
const { t } = useI18n();
const titleKey: Record<string, string> = {
	Home: "home.title",
	Providers: "providers.catalog.title",
	ProvidersQuota: "providers.quota.title",
	ApiKeys: "apiKeys.title",
	Usage: "usage.title",
	Endpoints: "endpoints.title",
	Settings: "settings.title",
};
const title = computed(() => t(titleKey[page.component] ?? "nav.home"));
</script>

<template>
	<DashboardShell :inertia-page="true" :username="page.props.auth?.username">
		<template #header-context>
			<span class="text-sm font-medium">{{ title }}</span>
		</template>
		<slot />
	</DashboardShell>
</template>
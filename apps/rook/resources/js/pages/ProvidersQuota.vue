<script setup lang="ts">
import {Head, usePage} from "@inertiajs/vue3";
import {useI18n} from "vue-i18n";
import InertiaLayout from "@/layouts/InertiaLayout.vue";
import type {ProvidersQuotaResponse} from "@/lib/api";
import ProvidersQuotaView from "@/views/ProvidersQuotaView.vue";

interface ProvidersQuotaPageProps extends Record<string, unknown> {
	quota: ProvidersQuotaResponse | null;
	error: string | null;
}

const page = usePage<ProvidersQuotaPageProps>();
const {t} = useI18n();
</script>

<template>
	<Head :title="t('providers.quota.title')" />
	<InertiaLayout>
		<ProvidersQuotaView
			:initial-error="page.props.error"
			:initial-quota="page.props.quota"
		/>
	</InertiaLayout>
</template>
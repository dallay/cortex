<script setup lang="ts">
import {Head, usePage} from "@inertiajs/vue3";
import {useI18n} from "vue-i18n";
import InertiaLayout from "@/layouts/InertiaLayout.vue";
import type {ApiKeyRecordResponse} from "@/lib/api";
import ApiKeysView from "@/views/ApiKeysView.vue";

interface ApiKeysPageProps extends Record<string, unknown> {
	apiKeys: ApiKeyRecordResponse[];
	pagination: {total: number; limit: number; offset: number};
	loadError: string | null;
	openCreateModal?: boolean;
}

const page = usePage<ApiKeysPageProps>();
const {t} = useI18n();
</script>

<template>
	<Head :title="t('apiKeys.title')" />
	<InertiaLayout>
		<ApiKeysView
			:inertia-page="true"
			:initial-api-keys="page.props.apiKeys"
			:initial-load-error="page.props.loadError"
			:initial-open-create-modal="Boolean(page.props.openCreateModal)"
			:initial-pagination="page.props.pagination"
		/>
	</InertiaLayout>
</template>
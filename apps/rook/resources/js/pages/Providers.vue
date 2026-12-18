<script setup lang="ts">
import {Head, usePage} from "@inertiajs/vue3";
import {useI18n} from "vue-i18n";
import {useProviderDescriptors} from "@/composables/useProviderDescriptors";
import InertiaLayout from "@/layouts/InertiaLayout.vue";
import type {ProviderConnectionResponse, ProviderDescriptorResponse} from "@/lib/api";
import ProvidersView from "@/views/ProvidersView.vue";

interface ProvidersPageProps extends Record<string, unknown> {
	providers: ProviderConnectionResponse[];
	providerDescriptors: ProviderDescriptorResponse[];
}

const page = usePage<ProvidersPageProps>();
const {t} = useI18n();
const {descriptors} = useProviderDescriptors();
descriptors.value = page.props.providerDescriptors;
</script>

<template>
	<Head :title="t('providers.catalog.title')" />
	<InertiaLayout>
		<ProvidersView
			:initial-provider-descriptors="true"
			:initial-providers="page.props.providers"
			:inertia-page="true"
		/>
	</InertiaLayout>
</template>
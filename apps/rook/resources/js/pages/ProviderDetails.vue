<script setup lang="ts">
import {Head, usePage} from "@inertiajs/vue3";
import {useProviderDescriptors} from "@/composables/useProviderDescriptors";
import InertiaLayout from "@/layouts/InertiaLayout.vue";
import type {ProviderConnectionResponse, ProviderDescriptorResponse} from "@/lib/api";
import ProviderDetailsView from "@/views/ProviderDetailsView.vue";

interface ProviderDetailsPageProps extends Record<string, unknown> {
	providerKind: string;
	providers: ProviderConnectionResponse[];
	providerDescriptors: ProviderDescriptorResponse[];
}

const page = usePage<ProviderDetailsPageProps>();
const {descriptors} = useProviderDescriptors();
descriptors.value = page.props.providerDescriptors;
</script>

<template>
	<Head :title="page.props.providerKind" />
	<InertiaLayout>
		<ProviderDetailsView
			:initial-provider-descriptors="true"
			:initial-providers="page.props.providers"
			:inertia-page="true"
			:provider-kind="page.props.providerKind"
		/>
	</InertiaLayout>
</template>
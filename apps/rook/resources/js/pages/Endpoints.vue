<script setup lang="ts">
import {Head} from "@inertiajs/vue3";
import {useI18n} from "vue-i18n";
import InertiaLayout from "@/layouts/InertiaLayout.vue";
import EndpointsView from "@/views/EndpointsView.vue";

const {t} = useI18n();
</script>

<template>
	<Head :title="t('endpoints.title')" />
	<InertiaLayout>
		<EndpointsView />
	</InertiaLayout>
</template>
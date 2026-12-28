<script setup lang="ts">
import {Head, usePage} from "@inertiajs/vue3";
import {useI18n} from "vue-i18n";
import InertiaLayout from "@/layouts/InertiaLayout.vue";
import type {HealthResponse, RuntimeSettingsResponse} from "@/lib/api";
import SettingsView from "@/views/SettingsView.vue";

interface SettingsPageProps extends Record<string, unknown> {
	health: HealthResponse | null;
	runtimeSettings: RuntimeSettingsResponse | null;
}

const page = usePage<SettingsPageProps>();
const {t} = useI18n();
</script>

<template>
	<Head :title="t('settings.title')" />
	<InertiaLayout>
		<SettingsView
			:initial-health="page.props.health"
			:initial-runtime-settings="page.props.runtimeSettings"
		/>
	</InertiaLayout>
</template>
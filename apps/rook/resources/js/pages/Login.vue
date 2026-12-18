<script setup lang="ts">
import {Head, usePage} from "@inertiajs/vue3";
import {useI18n} from "vue-i18n";
import LoginView from "@/views/LoginView.vue";

interface LoginPageProps extends Record<string, unknown> {
	bootstrapRequired: boolean;
}

const page = usePage<LoginPageProps>();
const {t} = useI18n();
</script>

<template>
	<Head :title="t('auth.title')" />
	<LoginView
		:bootstrap-required="page.props.bootstrapRequired"
		:inertia-page="true"
	/>
</template>
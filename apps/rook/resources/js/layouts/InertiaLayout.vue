<script setup lang="ts">
import {usePage} from "@inertiajs/vue3";
import {computed} from "vue";
import {useI18n} from "vue-i18n";
import AppSidebar from "@/components/AppSidebar.vue";
import {LocaleSwitcher} from "@/components/ui/locale-switcher";
import {Separator} from "@/components/ui/separator";
import {SidebarInset, SidebarProvider, SidebarTrigger} from "@/components/ui/sidebar";
import ThemeToggle from "@/components/ui/theme-toggle/ThemeToggle.vue";

interface SharedPageProps extends Record<string, unknown> {
	auth?: {username: string | null};
}

const page = usePage<SharedPageProps>();
const {t} = useI18n();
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
	<SidebarProvider>
		<AppSidebar :inertia-page="true" :username="page.props.auth?.username" />
		<SidebarInset>
			<header class="flex h-16 shrink-0 items-center gap-2 px-4">
				<div class="flex items-center gap-2">
					<SidebarTrigger class="-ml-1" />
					<Separator
						class="mr-2 data-[orientation=vertical]:h-4"
						orientation="vertical"
					/>
					<h1 class="text-sm font-medium">{{ title }}</h1>
				</div>
				<div class="ml-auto flex items-center gap-2">
					<LocaleSwitcher />
					<ThemeToggle />
				</div>
			</header>
			<main class="flex flex-1 flex-col gap-4 p-4 pt-0">
				<slot />
			</main>
		</SidebarInset>
	</SidebarProvider>
</template>
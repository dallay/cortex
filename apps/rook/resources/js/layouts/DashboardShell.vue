<script setup lang="ts">
import AppSidebar from "@/components/AppSidebar.vue";
import SkipLink from "@/components/SkipLink.vue";
import { LocaleSwitcher } from "@/components/ui/locale-switcher";
import { Separator } from "@/components/ui/separator";
import {
	SidebarInset,
	SidebarProvider,
	SidebarTrigger,
} from "@/components/ui/sidebar";
import ThemeToggle from "@/components/ui/theme-toggle/ThemeToggle.vue";

const props = withDefaults(
	defineProps<{
		inertiaPage?: boolean;
		username?: string | null;
	}>(),
	{
		inertiaPage: false,
		username: null,
	},
);
</script>

<template>
	<SidebarProvider>
		<SkipLink target="#main-content" />
		<AppSidebar :inertia-page="props.inertiaPage" :username="props.username" />
		<SidebarInset>
			<header class="flex h-16 shrink-0 items-center gap-2 px-4">
				<div class="flex items-center gap-2">
					<SidebarTrigger class="-ml-1" />
					<Separator
						class="mr-2 data-[orientation=vertical]:h-4"
						orientation="vertical"
					/>
					<slot name="header-context" />
				</div>
				<div class="ml-auto flex items-center gap-2">
					<LocaleSwitcher />
					<ThemeToggle />
				</div>
			</header>
			<main
				id="main-content"
				tabindex="-1"
				class="flex flex-1 flex-col gap-4 p-4 pt-0 focus:outline-none"
			>
				<slot />
			</main>
		</SidebarInset>
	</SidebarProvider>
</template>

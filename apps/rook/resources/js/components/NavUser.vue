<script lang="ts" setup>
import {router as inertiaRouter} from "@inertiajs/vue3";
import {LogOut, Settings, User} from "@lucide/vue";
import {computed, ref} from "vue";
import {useI18n} from "vue-i18n";
import {useRouter} from "vue-router";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  useSidebar,
} from "@/components/ui/sidebar";
import {getInertiaCsrfToken} from "@/lib/inertiaCsrf";
import {useAuthStore} from "@/stores/auth";

const {t} = useI18n();
const props = withDefaults(defineProps<{
  inertiaPage?: boolean;
  username?: string | null;
}>(), {inertiaPage: false});
const {isMobile} = useSidebar();
const auth = useAuthStore();
const router = props.inertiaPage ? null : useRouter();

const displayName = computed(
  () => props.username ?? auth.currentUser?.displayName ?? "Rook Admin",
);
const email = computed(() => auth.currentUser?.email ?? "admin@rook.local");
const logoutError = ref<string | null>(null);

async function handleOpenSettings() {
  if (props.inertiaPage) {
    inertiaRouter.visit("/dashboard/settings");
    return;
  }

  await router?.push({name: "Settings"});
}

async function handleLogout() {
  if (props.inertiaPage) {
    logoutError.value = null;
    try {
      const csrfToken = await getInertiaCsrfToken();
      inertiaRouter.post("/logout", {}, {
        headers: {"X-CSRF-Token": csrfToken},
        onError: () => {
          logoutError.value = t("auth.error.unknown");
        },
      });
    } catch {
      logoutError.value = t("auth.error.unknown");
    }
    return;
  }

  await auth.logout();
  await router?.push({name: "Login"});
}
</script>

<template>
  <SidebarMenu>
    <SidebarMenuItem>
      <DropdownMenu>
        <DropdownMenuTrigger as-child>
          <SidebarMenuButton
            class="data-[state=open]:bg-sidebar-accent data-[state=open]:text-sidebar-accent-foreground"
            size="lg"
          >
            <div
              class="flex aspect-square size-8 items-center justify-center rounded-lg bg-sidebar-primary text-sidebar-primary-foreground">
              <User class="size-4"/>
            </div>
            <div class="grid flex-1 text-left text-sm leading-tight">
              <span class="truncate font-medium">{{ displayName }}</span>
              <span class="truncate text-xs text-muted-foreground">{{ email }}</span>
            </div>
          </SidebarMenuButton>
        </DropdownMenuTrigger>
        <DropdownMenuContent
          :align="'end'"
          :side="isMobile ? 'bottom' : 'right'"
          :side-offset="4"
          class="w-56 rounded-lg"
        >
          <DropdownMenuLabel>{{ t('nav.settings') }}</DropdownMenuLabel>
          <DropdownMenuSeparator/>
          <DropdownMenuItem @click="handleOpenSettings">
            <Settings class="text-muted-foreground"/>
            <span>{{ t('nav.settings') }}</span>
          </DropdownMenuItem>
          <p v-if="logoutError" class="px-2 py-1 text-xs text-destructive" role="alert">
            {{ logoutError }}
          </p>
          <DropdownMenuSeparator/>
          <DropdownMenuItem @click="handleLogout">
            <LogOut class="text-muted-foreground"/>
            <span>{{ t('auth.logout') }}</span>
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </SidebarMenuItem>
  </SidebarMenu>
</template>

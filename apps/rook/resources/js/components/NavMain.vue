<script lang="ts" setup>
import {Link as InertiaLink} from "@inertiajs/vue3";
import {ChevronRight} from "@lucide/vue";
import type {Component} from "vue";
import {computed} from "vue";
import {useI18n} from "vue-i18n";
import {RouterLink} from "vue-router";
import {Collapsible, CollapsibleContent, CollapsibleTrigger,} from "@/components/ui/collapsible";
import {
  SidebarGroup,
  SidebarGroupLabel,
  SidebarMenu,
  SidebarMenuAction,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSub,
  SidebarMenuSubButton,
  SidebarMenuSubItem,
} from "@/components/ui/sidebar";

const {t} = useI18n();

const props = withDefaults(defineProps<{
  inertiaPage?: boolean;
  items: {
    title: string;
    url: string;
    icon: Component;
    isActive?: boolean;
    fullPage?: boolean;
    items?: {
      title: string;
      url: string;
    }[];
  }[];
}>(), {inertiaPage: false});

const linkComponent = computed(() =>
	props.inertiaPage ? InertiaLink : RouterLink,
);
const resolveLinkComponent = (fullPage = false) =>
	props.inertiaPage && fullPage ? "a" : linkComponent.value;
const linkProps = (url: string) =>
	props.inertiaPage
		? { href: url === "/" ? "/dashboard/" : `/dashboard${url}` }
		: { to: url };
</script>

<template>
  <SidebarGroup>
    <SidebarGroupLabel>{{ t('sidebar.platform') }}</SidebarGroupLabel>
    <SidebarMenu>
      <Collapsible v-for="item in items" :key="item.title" :default-open="item.isActive" as-child>
        <SidebarMenuItem>
          <SidebarMenuButton :tooltip="item.title" as-child>
            <component
              :is="resolveLinkComponent(item.fullPage)"
              v-bind="linkProps(item.url)"
            >
              <component :is="item.icon"/>
              <span>{{ item.title }}</span>
            </component>
          </SidebarMenuButton>
          <template v-if="item.items?.length">
            <CollapsibleTrigger as-child>
              <SidebarMenuAction class="data-[state=open]:rotate-90">
                <ChevronRight/>
                <span class="sr-only">Toggle</span>
              </SidebarMenuAction>
            </CollapsibleTrigger>
            <CollapsibleContent>
              <SidebarMenuSub>
                <SidebarMenuSubItem v-for="subItem in item.items" :key="subItem.title">
                  <SidebarMenuSubButton as-child>
                    <component :is="linkComponent" v-bind="linkProps(subItem.url)">
                      <span>{{ subItem.title }}</span>
                    </component>
                  </SidebarMenuSubButton>
                </SidebarMenuSubItem>
              </SidebarMenuSub>
            </CollapsibleContent>
          </template>
        </SidebarMenuItem>
      </Collapsible>
    </SidebarMenu>
  </SidebarGroup>
</template>

<script lang="ts" setup>
import {Link as InertiaLink} from "@inertiajs/vue3";
import type {Component} from "vue";
import {computed} from "vue";
import {useI18n} from "vue-i18n";
import {RouterLink} from "vue-router";
import {
  SidebarGroup,
  SidebarGroupLabel,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
} from "@/components/ui/sidebar";

const {t} = useI18n();

const props = withDefaults(defineProps<{
  inertiaPage?: boolean;
  items: { title: string; url: string; icon: Component }[];
}>(), {inertiaPage: false});

const isExternalUrl = (url: string) => /^https?:\/\//i.test(url);
const internalLinkComponent = computed(() => props.inertiaPage ? InertiaLink : RouterLink);
const linkComponent = (url: string) => isExternalUrl(url) ? "a" : internalLinkComponent.value;
const linkProps = (url: string) => {
  if (isExternalUrl(url)) {
    return {href: url, target: "_blank", rel: "noopener noreferrer"};
  }
  return props.inertiaPage
    ? {href: url === "/" ? "/dashboard/" : `/dashboard${url}`}
    : {to: url};
};
</script>

<template>
  <SidebarGroup class="mt-auto">
    <SidebarGroupLabel>{{ t("nav.support") }}</SidebarGroupLabel>
    <SidebarMenu>
      <SidebarMenuItem v-for="item in items" :key="item.title">
        <SidebarMenuButton :tooltip="item.title" as-child>
          <component :is="linkComponent(item.url)" v-bind="linkProps(item.url)">
            <component :is="item.icon"/>
            <span>{{ item.title }}</span>
          </component>
        </SidebarMenuButton>
      </SidebarMenuItem>
    </SidebarMenu>
  </SidebarGroup>
</template>

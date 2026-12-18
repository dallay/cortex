<script lang="ts" setup>
import {Link as InertiaLink} from "@inertiajs/vue3";
import type {Component} from "vue";
import {computed} from "vue";
import {RouterLink} from "vue-router";
import {
  SidebarGroup,
  SidebarGroupLabel,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
} from "@/components/ui/sidebar";

const props = withDefaults(defineProps<{
  inertiaPage?: boolean;
  items: { title: string; url: string; icon: Component }[];
}>(), {inertiaPage: false});

const linkComponent = computed(() => props.inertiaPage ? InertiaLink : RouterLink);
const linkProps = (url: string) => props.inertiaPage
  ? {href: `/dashboard${url}`}
  : {to: url};
</script>

<template>
  <SidebarGroup class="mt-auto">
    <SidebarGroupLabel>Support</SidebarGroupLabel>
    <SidebarMenu>
      <SidebarMenuItem v-for="item in items" :key="item.title">
        <SidebarMenuButton :tooltip="item.title" as-child>
          <component :is="linkComponent" v-bind="linkProps(item.url)">
            <component :is="item.icon"/>
            <span>{{ item.title }}</span>
          </component>
        </SidebarMenuButton>
      </SidebarMenuItem>
    </SidebarMenu>
  </SidebarGroup>
</template>

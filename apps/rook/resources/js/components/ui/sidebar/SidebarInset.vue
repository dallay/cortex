<script lang="ts" setup>
import type {HTMLAttributes} from "vue";
import {cn} from "@/lib/utils";

const props = withDefaults(
  defineProps<{
    as?: string;
    class?: HTMLAttributes["class"];
  }>(),
  {
    as: "div",
  },
);
</script>

<template>
  <component
    :is="props.as"
    :class="cn(
      'bg-background relative flex w-full flex-1 flex-col',
      'md:peer-data-[variant=inset]:m-2 md:peer-data-[variant=inset]:ml-0 md:peer-data-[variant=inset]:rounded-xl md:peer-data-[variant=inset]:shadow-sm md:peer-data-[variant=inset]:peer-data-[state=collapsed]:ml-2',
      props.class,
    )"
    data-slot="sidebar-inset"
  >
    <slot/>
  </component>
</template>

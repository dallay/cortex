<script lang="ts" setup>
import type {PrimitiveProps} from "reka-ui";
import {Primitive} from "reka-ui";
import type {ButtonHTMLAttributes, HTMLAttributes} from "vue";
import {computed} from "vue";
import {cn} from "@/lib/utils";
import type {ButtonVariants} from ".";
import {buttonVariants} from ".";

interface Props extends PrimitiveProps {
  variant?: ButtonVariants["variant"];
  size?: ButtonVariants["size"];
  class?: HTMLAttributes["class"];
  type?: ButtonHTMLAttributes["type"];
}

const props = withDefaults(defineProps<Props>(), {
  as: "button",
});

const resolvedType = computed(
  () =>
    props.type ?? (props.as === "button" && !props.asChild ? "button" : undefined),
);
</script>

<template>
  <Primitive
    :as="as"
    :as-child="asChild"
    :class="cn(buttonVariants({ variant, size }), props.class)"
    :data-size="size"
    :data-variant="variant"
    :type="resolvedType"
    data-slot="button"
  >
    <slot/>
  </Primitive>
</template>

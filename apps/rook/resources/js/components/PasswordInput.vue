<script lang="ts" setup>
import {Eye, EyeOff} from "@lucide/vue";
import {useVModel} from "@vueuse/core";
import {ref} from "vue";
import {Button} from "@/components/ui/button";
import {Input} from "@/components/ui/input";

const props = defineProps<{
  id?: string;
  name?: string;
  type?: "current-password" | "new-password";
  required?: boolean;
  error?: boolean;
  ariaInvalid?: boolean;
  ariaDescribedby?: string;
  modelValue?: string;
}>();

const emit = defineEmits<{
  "update:modelValue": [value: string];
}>();

const model = useVModel(props, "modelValue", emit, {
  passive: true,
});

const showPassword = ref(false);

const toggleVisibility = () => {
  showPassword.value = !showPassword.value;
};
</script>

<template>
  <div class="relative">
    <Input
      :id="id"
      :name="name"
      v-model="model"
      :aria-describedby="ariaDescribedby"
      :aria-invalid="ariaInvalid"
      :autocomplete="type"
      :class="{ 'border-destructive': error }"
      :required="required"
      :type="showPassword ? 'text' : 'password'"
      class="pr-10"
    />
    <Button
      :aria-label="showPassword ? 'Hide password' : 'Show password'"
      class="absolute right-0 top-0 h-full px-3 py-2 hover:bg-transparent"
      size="sm"
      type="button"
      variant="ghost"
      @click="toggleVisibility"
    >
      <Eye v-if="!showPassword" class="h-4 w-4 text-muted-foreground"/>
      <EyeOff v-else class="h-4 w-4 text-muted-foreground"/>
    </Button>
  </div>
</template>

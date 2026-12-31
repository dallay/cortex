<script lang="ts" setup>
import {computed, onMounted, ref} from "vue";
import {useI18n} from "vue-i18n";
import AsyncViewState from "@/components/AsyncViewState.vue";
import ErrorBanner from "@/components/ErrorBanner.vue";
import PageHeader from "@/components/PageHeader.vue";
import {Button} from "@/components/ui/button";
import {FieldError} from "@/components/ui/field";
import {Input} from "@/components/ui/input";
import {NativeSelect, NativeSelectOption} from "@/components/ui/native-select";
import {useModelAliases} from "@/composables/useModelAliases";
import {useProviders} from "@/composables/useProviders";
import {validateModelAlias} from "@/lib/modelAliasValidation";

const {t} = useI18n();
const {aliases, loading, saving, error, fetch, create, remove} = useModelAliases();
const {providers, fetch: fetchProviders} = useProviders();
const alias = ref("");
const canonical = ref("");
const providerId = ref("");
const issues = ref<string[]>([]);
const operationError = ref<string | null>(null);

const aliasErrors = computed(() =>
  issues.value
    .filter(
      (code) => code === "alias_required" || code === "reserved_combo_prefix",
    )
    .map((code) => t(`modelAliases.errors.${code}`)),
);
const canonicalError = computed(() =>
  issues.value.includes("canonical_required")
    ? t("modelAliases.errors.canonical_required")
    : null,
);

async function submit() {
  issues.value = validateModelAlias({
    alias: alias.value,
    canonical: canonical.value
  }).map((issue) => issue.code);
  operationError.value = null;
  if (issues.value.length > 0) return;
  const success = await create({
    alias: alias.value.trim(),
    canonical: canonical.value.trim(),
    providerId: providerId.value || null,
  });
  if (success) {
    alias.value = "";
    canonical.value = "";
    providerId.value = "";
  } else {
    operationError.value = error.value;
  }
}

async function deleteAlias(value: string) {
  if (!globalThis.confirm(t("modelAliases.deleteConfirm", {alias: value}))) return;
  operationError.value = null;
  if (!(await remove(value))) operationError.value = error.value;
}

function dismissOperationError() {
  if (error.value === operationError.value) error.value = null;
  operationError.value = null;
}

onMounted(() => void Promise.all([fetch(), fetchProviders()]));
</script>

<template>
  <div class="space-y-6">
    <PageHeader :description="t('modelAliases.description')" :title="t('modelAliases.title')"/>
    <ErrorBanner v-if="operationError" :message="operationError" :on-dismiss="dismissOperationError"/>
    <AsyncViewState
      :empty="aliases.length === 0"
      :empty-title="t('modelAliases.empty')"
      :error="operationError ? null : error"
      :loading="loading && aliases.length === 0"
      :on-retry="fetch"
    >
      <div class="overflow-x-auto rounded-lg border">
      <table class="w-full text-sm">
        <thead>
        <tr class="border-b text-left">
          <th class="p-3">{{ t("modelAliases.alias") }}</th>
          <th class="p-3">{{ t("modelAliases.canonical") }}</th>
          <th class="p-3">{{ t("modelAliases.provider") }}</th>
          <th class="p-3">{{ t("common.actions") }}</th>
        </tr>
        </thead>
        <tbody>
        <tr v-for="item in aliases" :key="item.alias" class="border-b last:border-0">
          <td class="p-3 font-mono">{{ item.alias }}</td>
          <td class="p-3">{{ item.canonical }}</td>
          <td class="p-3">{{ item.providerId ?? "—" }}</td>
          <td class="p-3">
            <Button :data-testid="`model-alias-delete-${item.alias}`" size="sm"
                    type="button" variant="destructive" @click="deleteAlias(item.alias)">
              {{ t("common.delete") }}
            </Button>
          </td>
        </tr>
        </tbody>
      </table>
      </div>
    </AsyncViewState>
    <form class="grid gap-3 rounded-lg border p-4 md:grid-cols-4" data-testid="model-alias-form"
          @submit.prevent="submit">
      <div><label class="text-sm font-medium" for="model-alias">{{
          t("modelAliases.alias")
        }}</label><Input id="model-alias" v-model="alias"
                         :aria-describedby="aliasErrors.length > 0 ? 'model-alias-error' : undefined"
                         :aria-invalid="aliasErrors.length > 0 || undefined"
                         :placeholder="t('modelAliases.aliasPlaceholder')"
                         data-testid="model-alias-input"/>
        <FieldError
          v-if="aliasErrors.length > 0"
          id="model-alias-error"
          :errors="aliasErrors"
          class="mt-1 text-xs"
        /></div>
      <div><label class="text-sm font-medium" for="model-canonical">{{
          t("modelAliases.canonical")
        }}</label><Input id="model-canonical" v-model="canonical"
                         :aria-describedby="canonicalError ? 'model-canonical-error' : undefined"
                         :aria-invalid="Boolean(canonicalError) || undefined"
                         :placeholder="t('modelAliases.canonicalPlaceholder')"
                         data-testid="model-alias-canonical"/>
        <FieldError
          v-if="canonicalError"
          id="model-canonical-error"
          class="mt-1 text-xs"
        >{{ canonicalError }}</FieldError></div>
      <div><label class="text-sm font-medium" for="model-provider">{{
          t("modelAliases.provider")
        }}</label>
        <NativeSelect id="model-provider" v-model="providerId">
          <NativeSelectOption value="">{{ t("modelAliases.providerAny") }}</NativeSelectOption>
          <NativeSelectOption v-for="provider in providers" :key="provider.id"
                              :value="provider.providerRuntimeId">{{ provider.name }}
          </NativeSelectOption>
        </NativeSelect>
      </div>
      <div class="flex items-end">
        <Button :disabled="saving" data-testid="model-alias-create" type="submit">
          {{ t("modelAliases.create") }}
        </Button>
      </div>
    </form>
  </div>
</template>

<script lang="ts" setup>
import {CircleDot, Pencil, Play, Plus, Trash2, X} from "@lucide/vue";
import {computed, onMounted, ref, watch} from "vue";
import {useI18n} from "vue-i18n";
import {useRouter} from "vue-router";
import AsyncViewState from "@/components/AsyncViewState.vue";
import ErrorBanner from "@/components/ErrorBanner.vue";
import PageHeader from "@/components/PageHeader.vue";
import {Button} from "@/components/ui/button";
import {FieldError} from "@/components/ui/field";
import {Input} from "@/components/ui/input";
import {NativeSelect, NativeSelectOption} from "@/components/ui/native-select";
import {useAvailableModels} from "@/composables/useAvailableModels";
import {useCombos} from "@/composables/useCombos";
import type {ComboResponse} from "@/lib/api";
import {normalizeComboAlias, validateComboAlias} from "@/lib/comboAliasValidation";
import {
  COMBO_MAX_STEPS,
  COMBO_NAME_MAX_LENGTH,
  type ComboDraft,
  type ComboValidationIssue,
  emptyComboDraft,
  emptyComboStep,
  toCreateComboRequest,
  validateComboDraft,
} from "@/lib/comboValidation";

const {t} = useI18n();
const router = useRouter();

const {
  combos,
  aliasesByComboId,
  aliasError,
  loading,
  saving,
  error,
  fetch,
  create,
  update,
  remove,
  fetchAliases,
  createAlias,
  removeAlias,
} = useCombos();
const {
  modelsByProvider,
  fetch: fetchModels,
  fetchProviders,
} = useAvailableModels();

const showForm = ref(false);
const editingId = ref<string | null>(null);
const draft = ref<ComboDraft>(emptyComboDraft());
const issues = ref<ComboValidationIssue[]>([]);
const submitError = ref<string | null>(null);
const aliasDrafts = ref<Record<string, string>>({});
const aliasIssues = ref<Record<string, string | null>>({});
const aliasOperationErrors = ref<Record<string, string | null>>({});

// Only active providers with a non-empty model catalog can feed a step.
const providerOptions = computed(() =>
  modelsByProvider.value.map((entry) => ({
    id: entry.provider.id,
    name: entry.provider.name,
    models: entry.models,
  })),
);

const hasProviders = computed(() => providerOptions.value.length > 0);
const canAddStep = computed(() => draft.value.steps.length < COMBO_MAX_STEPS);

const nameIssue = computed(() =>
  issues.value.find(
    (issue) =>
      issue.code === "name_required" || issue.code === "name_too_long",
  ),
);

function providerLabel(providerId: string): string {
  return (
    providerOptions.value.find((entry) => entry.id === providerId)?.name ??
    providerId
  );
}

function modelsFor(providerId: string): string[] {
  return (
    providerOptions.value.find((entry) => entry.id === providerId)?.models ?? []
  );
}

function sortedSteps(combo: ComboResponse) {
  return [...combo.steps].sort((a, b) => a.priority - b.priority);
}

function firstStepIssue(index: number): ComboValidationIssue | undefined {
  return issues.value.find((issue) => issue.stepIndex === index);
}

function stepHasProviderIssue(index: number): boolean {
  return issues.value.some(
    (issue) =>
      issue.stepIndex === index && issue.code === "step_provider_required",
  );
}

function stepHasModelIssue(index: number): boolean {
  return issues.value.some(
    (issue) => issue.stepIndex === index && issue.code === "step_model_required",
  );
}

function stepHasPriorityIssue(index: number): boolean {
  return issues.value.some(
    (issue) =>
      issue.stepIndex === index &&
      (issue.code === "step_priority_invalid" ||
        issue.code === "step_priority_duplicate"),
  );
}

function issueMessage(issue?: ComboValidationIssue): string {
  if (!issue) return "";
  return t(`combos.errors.${issue.code}`, {priority: issue.priority ?? ""});
}

/**
 * Smallest priority that is not used yet, so adding a step never produces a
 * duplicate that the backend would reject.
 */
function nextPriority(): number {
  const used = new Set(draft.value.steps.map((step) => step.priority));
  for (let priority = 1; priority <= 255; priority += 1) {
    if (!used.has(priority)) return priority;
  }
  return 255;
}

function resetForm() {
  showForm.value = false;
  editingId.value = null;
  draft.value = emptyComboDraft();
  issues.value = [];
  submitError.value = null;
}

function startCreate() {
  resetForm();
  showForm.value = true;
}

function startEdit(combo: ComboResponse) {
  editingId.value = combo.id;
  draft.value = {
    name: combo.name,
    steps: combo.steps.map((step) => ({...step})),
  };
  issues.value = [];
  submitError.value = null;
  showForm.value = true;
}

function addStep() {
  if (!canAddStep.value) return;
  draft.value.steps.push(emptyComboStep(nextPriority()));
}

function removeStep(index: number) {
  draft.value.steps.splice(index, 1);
}

function onProviderChange(index: number, value: unknown) {
  const step = draft.value.steps[index];
  if (!step) return;
  step.providerId = String(value ?? "");
  step.model = modelsFor(step.providerId)[0] ?? "";
}

function onPriorityChange(index: number, value: unknown) {
  const step = draft.value.steps[index];
  if (!step) return;
  const parsed = Number(value);
  step.priority = Number.isFinite(parsed) ? parsed : Number.NaN;
}

async function submit() {
  issues.value = validateComboDraft(draft.value);
  submitError.value = null;
  if (issues.value.length > 0) return;

  const payload = toCreateComboRequest(draft.value);
  const result = editingId.value
    ? await update(editingId.value, payload)
    : await create(payload);

  if (result) {
    resetForm();
  } else {
    submitError.value = error.value ?? t("combos.saveFailed");
  }
}

async function testCombo(combo: ComboResponse) {
  const target = aliasesByComboId.value[combo.id]?.[0]?.alias ?? combo.name;
  await router.push({
    name: "Playground",
    query: {model: target},
  });
}

async function confirmDelete(combo: ComboResponse) {
  if (!globalThis.confirm(t("combos.deleteConfirm", {name: combo.name}))) {
    return;
  }
  await remove(combo.id);
}

async function addComboAlias(combo: ComboResponse) {
  const value = aliasDrafts.value[combo.id] ?? "";
  const validation = validateComboAlias(value);
  if (validation.length > 0) {
    aliasIssues.value[combo.id] = validation[0]?.code ?? "alias_format_invalid";
    return;
  }

  aliasIssues.value[combo.id] = null;
  aliasOperationErrors.value[combo.id] = null;
  const alias = normalizeComboAlias(value);
  const created = await createAlias(combo.id, alias);
  if (created) {
    aliasDrafts.value[combo.id] = "";
  } else {
    aliasOperationErrors.value[combo.id] =
      aliasError.value[combo.id] ?? t("combos.aliasBackendError");
  }
}

async function confirmDeleteAlias(combo: ComboResponse, alias: string) {
  if (!globalThis.confirm(t("combos.aliasDeleteConfirm", {alias}))) return;
  aliasOperationErrors.value[combo.id] = null;
  const removed = await removeAlias(combo.id, alias);
  if (!removed) {
    aliasOperationErrors.value[combo.id] =
      aliasError.value[combo.id] ?? t("combos.aliasBackendError");
  }
}

async function loadAll() {
  await Promise.all([fetch(), fetchProviders(), fetchModels()]);
}

async function loadComboAliases(comboId: string) {
  await fetchAliases(comboId);
}

function dismissAliasOperationError(comboId: string) {
  if (aliasError.value[comboId] === aliasOperationErrors.value[comboId]) {
    aliasError.value[comboId] = null;
  }
  aliasOperationErrors.value[comboId] = null;
}

function dismissSubmitError() {
  if (error.value === submitError.value) error.value = null;
  submitError.value = null;
}

watch(
  combos,
  async (items) => {
    await Promise.all(items.map((combo) => loadComboAliases(combo.id)));
  },
  {immediate: true},
);

onMounted(loadAll);
</script>

<template>
  <div class="space-y-6">
    <PageHeader
      :description="t('combos.description')"
      :title="t('nav.combos')"
    >
      <Button
        :disabled="!hasProviders"
        data-testid="combos-create"
        type="button"
        @click="startCreate"
      >
        <Plus class="mr-2 h-4 w-4"/>
        {{ t("combos.create") }}
      </Button>
    </PageHeader>

    <p v-if="!hasProviders" class="text-sm text-muted-foreground">
      {{ t("combos.noProviders") }}
    </p>

    <AsyncViewState
      :empty="combos.length === 0 && !showForm"
      :empty-description="t('combos.emptyDescription')"
      :empty-icon="CircleDot"
      :empty-title="t('combos.empty')"
      :error="showForm ? null : error"
      :loading="loading && combos.length === 0"
      :on-retry="loadAll"
      retry-test-id="combos-retry"
    >
      <div class="space-y-4">
      <article
        v-for="combo in combos"
        :key="combo.id"
        class="rounded-lg border bg-card p-4"
        data-testid="combo-card"
      >
        <div class="flex flex-wrap items-start justify-between gap-3">
          <div class="space-y-1">
            <h2 class="text-lg font-semibold">{{ combo.name }}</h2>
            <p class="text-xs text-muted-foreground">
              {{ t("combos.strategy") }}: {{ combo.strategy }}
            </p>
          </div>
          <div class="flex gap-2">
            <Button
              :data-testid="`combo-test-${combo.id}`"
              size="sm"
              type="button"
              variant="outline"
              @click="testCombo(combo)"
            >
              <Play class="mr-1 h-3.5 w-3.5"/>
              {{ t("combos.test") }}
            </Button>
            <Button
              :data-testid="`combo-edit-${combo.id}`"
              size="sm"
              type="button"
              variant="outline"
              @click="startEdit(combo)"
            >
              <Pencil class="mr-1 h-3.5 w-3.5"/>
              {{ t("common.edit") }}
            </Button>
            <Button
              :data-testid="`combo-delete-${combo.id}`"
              size="sm"
              type="button"
              variant="destructive"
              @click="confirmDelete(combo)"
            >
              <Trash2 class="mr-1 h-3.5 w-3.5"/>
              {{ t("common.delete") }}
            </Button>
          </div>
        </div>

        <ol class="mt-4 space-y-2">
          <li
            v-for="step in sortedSteps(combo)"
            :key="step.priority"
            class="flex items-center gap-3 rounded-md border px-3 py-2 text-sm"
          >
            <span
              class="inline-flex h-6 w-6 items-center justify-center rounded-full bg-muted text-xs font-medium"
            >
              {{ step.priority }}
            </span>
            <span class="font-medium">{{ providerLabel(step.providerId) }}</span>
            <span class="text-muted-foreground">{{ step.model }}</span>
          </li>
        </ol>

        <section
          :aria-label="t('combos.aliases')"
          class="mt-4 space-y-3 border-t pt-4"
        >
          <h3 class="text-sm font-semibold">{{ t("combos.aliases") }}</h3>

          <ErrorBanner
            v-if="aliasOperationErrors[combo.id]"
            :message="aliasOperationErrors[combo.id] ?? ''"
            :on-dismiss="() => dismissAliasOperationError(combo.id)"
          />
          <ErrorBanner
            v-if="aliasError[combo.id] && !aliasOperationErrors[combo.id]"
            :message="aliasError[combo.id] ?? t('combos.aliasLoadFailed')"
            :on-retry="() => loadComboAliases(combo.id)"
          />

          <ul
            v-if="aliasesByComboId[combo.id]?.length"
            class="space-y-2"
          >
            <li
              v-for="item in aliasesByComboId[combo.id]"
              :key="item.alias"
              class="flex items-center justify-between gap-2 rounded-md bg-muted px-3 py-2 text-sm"
            >
              <code>{{ item.alias }}</code>
              <Button
                :aria-label="`${t('combos.aliasDelete')}: ${item.alias}`"
                :data-testid="`combo-alias-delete-${combo.id}-${item.alias.replace('/', '-')}`"
                size="sm"
                type="button"
                variant="ghost"
                @click="confirmDeleteAlias(combo, item.alias)"
              >
                <Trash2 class="mr-1 h-3.5 w-3.5"/>
                {{ t("combos.aliasDelete") }}
              </Button>
            </li>
          </ul>

          <form
            :data-testid="`combo-alias-form-${combo.id}`"
            class="flex flex-col gap-2 sm:flex-row"
            @submit.prevent="addComboAlias(combo)"
          >
            <div class="flex-1">
              <label :for="`combo-alias-input-${combo.id}`" class="sr-only">
                {{ t("combos.aliasPlaceholder") }}
              </label>
              <Input
                :id="`combo-alias-input-${combo.id}`"
                :aria-describedby="aliasIssues[combo.id] ? `combo-alias-error-${combo.id}` : undefined"
                :aria-invalid="Boolean(aliasIssues[combo.id]) || undefined"
                :data-testid="`combo-alias-input-${combo.id}`"
                :model-value="aliasDrafts[combo.id] ?? ''"
                :placeholder="t('combos.aliasPlaceholder')"
                autocomplete="off"
                @update:model-value="(value) => (aliasDrafts[combo.id] = String(value))"
              />
              <FieldError
                v-if="aliasIssues[combo.id]"
                :id="`combo-alias-error-${combo.id}`"
                class="mt-1 text-xs"
              >
                {{ t(`combos.aliasErrors.${aliasIssues[combo.id]}`) }}
              </FieldError>
            </div>
            <Button
              :data-testid="`combo-alias-add-${combo.id}`"
              size="sm"
              type="submit"
              variant="outline"
            >
              <Plus class="mr-1 h-3.5 w-3.5"/>
              {{ t("combos.aliasAdd") }}
            </Button>
          </form>
        </section>
      </article>
      </div>
    </AsyncViewState>

    <form
      v-if="showForm"
      class="space-y-5 rounded-lg border bg-card p-4"
      data-testid="combo-form"
      @submit.prevent="submit"
    >
      <div class="flex items-center justify-between">
        <h2 class="text-lg font-semibold">
          {{ editingId ? t("combos.editTitle") : t("combos.createNew") }}
        </h2>
        <Button
          data-testid="combo-cancel"
          size="sm"
          type="button"
          variant="ghost"
          @click="resetForm"
        >
          <X class="mr-1 h-4 w-4"/>
          {{ t("common.cancel") }}
        </Button>
      </div>

      <div class="space-y-1">
        <label class="text-sm font-medium" for="combo-name">
          {{ t("combos.name") }}
        </label>
        <Input
          id="combo-name"
          :aria-describedby="nameIssue ? 'combo-name-error' : undefined"
          :aria-invalid="Boolean(nameIssue) || undefined"
          :maxlength="COMBO_NAME_MAX_LENGTH"
          :model-value="draft.name"
          :placeholder="t('combos.namePlaceholder')"
          data-testid="combo-name"
          @update:model-value="(value) => (draft.name = String(value))"
        />
        <FieldError
          v-if="nameIssue"
          id="combo-name-error"
          data-testid="combo-name-error"
        >
          {{ issueMessage(nameIssue) }}
        </FieldError>
      </div>

      <p class="text-sm text-muted-foreground">
        {{ t("combos.strategy") }}:
        <span class="font-medium">priority</span> —
        {{ t("combos.strategyPriority") }}
      </p>

      <fieldset class="space-y-3">
        <legend class="text-sm font-medium">{{ t("combos.steps") }}</legend>

        <div
          v-for="(step, index) in draft.steps"
          :key="index"
          class="grid gap-3 rounded-md border p-3 sm:grid-cols-[1fr_1fr_7rem_auto]"
        >
          <div class="space-y-1">
            <label
              :for="`combo-step-provider-${index}`"
              class="text-xs font-medium"
            >
              {{ t("combos.provider") }}
            </label>
            <NativeSelect
              :id="`combo-step-provider-${index}`"
              :aria-describedby="stepHasProviderIssue(index) ? `combo-step-error-${index}` : undefined"
              :aria-invalid="stepHasProviderIssue(index) || undefined"
              :data-testid="`combo-step-provider-${index}`"
              :model-value="step.providerId"
              @update:model-value="(value) => onProviderChange(index, value)"
            >
              <NativeSelectOption value="">
                {{ t("combos.providerPlaceholder") }}
              </NativeSelectOption>
              <NativeSelectOption
                v-for="option in providerOptions"
                :key="option.id"
                :value="option.id"
              >
                {{ option.name }}
              </NativeSelectOption>
            </NativeSelect>
          </div>

          <div class="space-y-1">
            <label
              :for="`combo-step-model-${index}`"
              class="text-xs font-medium"
            >
              {{ t("combos.model") }}
            </label>
            <NativeSelect
              :id="`combo-step-model-${index}`"
              :aria-describedby="stepHasModelIssue(index) ? `combo-step-error-${index}` : undefined"
              :aria-invalid="stepHasModelIssue(index) || undefined"
              :data-testid="`combo-step-model-${index}`"
              :disabled="modelsFor(step.providerId).length === 0"
              :model-value="step.model"
              @update:model-value="(value) => (step.model = String(value))"
            >
              <NativeSelectOption value="">
                {{ t("combos.modelPlaceholder") }}
              </NativeSelectOption>
              <NativeSelectOption
                v-for="model in modelsFor(step.providerId)"
                :key="model"
                :value="model"
              >
                {{ model }}
              </NativeSelectOption>
            </NativeSelect>
          </div>

          <div class="space-y-1">
            <label
              :for="`combo-step-priority-${index}`"
              class="text-xs font-medium"
            >
              {{ t("combos.priority") }}
            </label>
            <Input
              :id="`combo-step-priority-${index}`"
              :aria-describedby="stepHasPriorityIssue(index) ? `combo-step-error-${index}` : undefined"
              :aria-invalid="stepHasPriorityIssue(index) || undefined"
              :data-testid="`combo-step-priority-${index}`"
              :model-value="step.priority"
              max="255"
              min="1"
              step="1"
              type="number"
              @update:model-value="(value) => onPriorityChange(index, value)"
            />
          </div>

          <div class="flex items-end">
            <Button
              :aria-label="t('combos.removeStep')"
              :data-testid="`combo-step-remove-${index}`"
              :disabled="draft.steps.length === 1"
              size="icon"
              type="button"
              variant="ghost"
              @click="removeStep(index)"
            >
              <Trash2 class="h-4 w-4"/>
            </Button>
          </div>

          <FieldError
            v-if="firstStepIssue(index)"
            :id="`combo-step-error-${index}`"
            class="text-xs sm:col-span-4"
          >
            {{ t("combos.stepNumber", {index: index + 1}) }}:
            {{ issueMessage(firstStepIssue(index)) }}
          </FieldError>
        </div>

        <Button
          :disabled="!canAddStep"
          data-testid="combo-step-add"
          size="sm"
          type="button"
          variant="outline"
          @click="addStep"
        >
          <Plus class="mr-1 h-3.5 w-3.5"/>
          {{ t("combos.addStep") }}
        </Button>
      </fieldset>

      <ErrorBanner v-if="submitError" :message="submitError" :on-dismiss="dismissSubmitError"/>

      <div class="flex justify-end gap-2">
        <Button type="button" variant="outline" @click="resetForm">
          {{ t("common.cancel") }}
        </Button>
        <Button
          :disabled="saving"
          data-testid="combo-submit"
          type="submit"
        >
          {{ saving ? t("common.loading") : t("combos.save") }}
        </Button>
      </div>
    </form>
  </div>
</template>

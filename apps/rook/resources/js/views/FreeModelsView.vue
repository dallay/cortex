<script lang="ts" setup>
import {computed, onMounted, ref} from "vue";
import {useI18n} from "vue-i18n";
import {RouterLink} from "vue-router";
import EmptyState from "@/components/EmptyState.vue";
import ErrorBanner from "@/components/ErrorBanner.vue";
import LoadingState from "@/components/LoadingState.vue";
import PageHeader from "@/components/PageHeader.vue";
import {Input} from "@/components/ui/input";
import {NativeSelect, NativeSelectOption} from "@/components/ui/native-select";
import {useAvailableModels} from "@/composables/useAvailableModels";
import {
	FREE_MODEL_PROVIDER_NOTICES,
	HOSTED_FREE_MODELS,
	PROMOTIONAL_CREDITS,
} from "@/config/freeModelCatalog";
import {findCatalogEntry} from "@/config/providerCatalog";

const {t} = useI18n();
const {
	groups,
	loading: localModelsLoading,
	error: localModelsError,
	fetch: fetchLocalModels,
} = useAvailableModels();

type AccessCategory = "all" | "hosted" | "promotional" | "local";

const searchQuery = ref("");
const accessCategory = ref<AccessCategory>("all");
const providerFilter = ref("all");

function providerName(providerKind: string): string {
	const key = findCatalogEntry(providerKind).displayNameKey;
	return key ? t(key) : providerKind;
}

function matchesSearch(...values: string[]): boolean {
	const query = searchQuery.value.trim().toLocaleLowerCase();
	return query === "" || values.some((value) => value.toLocaleLowerCase().includes(query));
}

const providerOptions = computed(() => {
	const providerKinds = new Set([
		...HOSTED_FREE_MODELS.map((model) => model.providerKind),
		...PROMOTIONAL_CREDITS.map((offer) => offer.providerKind),
		"ollama",
	]);
	return [...providerKinds].map((kind) => ({
		kind,
		name: providerName(kind),
	}));
});

const hostedGroups = computed(() => {
	const visibleModels = HOSTED_FREE_MODELS.filter((model) => {
		if (providerFilter.value !== "all" && providerFilter.value !== model.providerKind) {
			return false;
		}
		return matchesSearch(
			model.modelId,
			model.modelName,
			providerName(model.providerKind),
		);
	});
	const providerKinds = [...new Set(visibleModels.map((model) => model.providerKind))];
	return providerKinds.map((providerKind) => ({
		providerKind,
		providerName: providerName(providerKind),
		noticeKey: FREE_MODEL_PROVIDER_NOTICES[providerKind],
		models: visibleModels.filter((model) => model.providerKind === providerKind),
	}));
});

const promotionalCredits = computed(() =>
	PROMOTIONAL_CREDITS.filter((offer) => {
		if (providerFilter.value !== "all" && providerFilter.value !== offer.providerKind) {
			return false;
		}
		return matchesSearch(providerName(offer.providerKind), "$5", "Cerebras");
	}),
);

const availableLocalModels = computed(() =>
	groups.value
		.filter((group) => group.providerKind === "ollama")
		.flatMap((group) =>
			group.models.map((modelId) => ({
				providerId: group.providerId,
				providerName: group.providerName,
				providerKind: group.providerKind,
				modelId,
			})),
		),
);

const localModels = computed(() => {
	if (providerFilter.value !== "all" && providerFilter.value !== "ollama") {
		return [];
	}
	return availableLocalModels.value.filter((model) =>
		matchesSearch(model.modelId, model.providerName, providerName(model.providerKind)),
	);
});

const showHosted = computed(() =>
	accessCategory.value === "all" || accessCategory.value === "hosted",
);
const showPromotional = computed(
	() => accessCategory.value === "all" || accessCategory.value === "promotional",
);
const showLocal = computed(
	() =>
		(accessCategory.value === "all" || accessCategory.value === "local") &&
		(providerFilter.value === "all" || providerFilter.value === "ollama"),
);
const hasResults = computed(
	() =>
		(showHosted.value && hostedGroups.value.length > 0) ||
		(showPromotional.value && promotionalCredits.value.length > 0) ||
		(showLocal.value && localModels.value.length > 0),
);
const showLocalEmpty = computed(
	() =>
		showLocal.value &&
		availableLocalModels.value.length === 0 &&
		!localModelsLoading.value &&
		!localModelsError.value &&
		searchQuery.value.trim() === "",
);
const showNoResults = computed(
	() =>
		!hasResults.value &&
		!showLocalEmpty.value &&
		!(showLocal.value && localModelsLoading.value) &&
		!(showLocal.value && localModelsError.value),
);

onMounted(() => void fetchLocalModels());
</script>

<template>
  <div class="space-y-6">
    <PageHeader :description="t('freeModels.description')" :title="t('freeModels.title')"/>

    <p class="rounded-lg border bg-muted/40 p-4 text-sm" data-testid="free-models-disclaimer">
      {{ t("freeModels.disclaimer") }}
    </p>

    <fieldset class="grid gap-4 md:grid-cols-3">
      <legend class="sr-only">{{ t("freeModels.filters") }}</legend>
      <div class="space-y-2">
        <label class="text-sm font-medium" for="free-model-search">{{ t("freeModels.search") }}</label>
        <Input
          id="free-model-search"
          v-model="searchQuery"
          class="bg-background text-sm"
          data-testid="free-model-search"
          :placeholder="t('freeModels.searchPlaceholder')"
          type="search"
        />
      </div>
      <div class="space-y-2">
        <label class="text-sm font-medium" for="free-model-category">{{ t("freeModels.accessType") }}</label>
        <NativeSelect id="free-model-category" v-model="accessCategory" data-testid="free-model-category">
          <NativeSelectOption value="all">{{ t("freeModels.categories.all") }}</NativeSelectOption>
          <NativeSelectOption value="hosted">{{ t("freeModels.categories.hosted") }}</NativeSelectOption>
          <NativeSelectOption value="promotional">{{ t("freeModels.categories.promotional") }}</NativeSelectOption>
          <NativeSelectOption value="local">{{ t("freeModels.categories.local") }}</NativeSelectOption>
        </NativeSelect>
      </div>
      <div class="space-y-2">
        <label class="text-sm font-medium" for="free-model-provider">{{ t("freeModels.provider") }}</label>
        <NativeSelect id="free-model-provider" v-model="providerFilter" data-testid="free-model-provider">
          <NativeSelectOption value="all">{{ t("freeModels.allProviders") }}</NativeSelectOption>
          <NativeSelectOption v-for="provider in providerOptions" :key="provider.kind" :value="provider.kind">
            {{ provider.name }}
          </NativeSelectOption>
        </NativeSelect>
      </div>
    </fieldset>

    <section v-if="showHosted" class="space-y-4" data-testid="free-models-hosted">
      <h2 class="text-xl font-semibold">{{ t("freeModels.categories.hosted") }}</h2>
      <div v-for="group in hostedGroups" :key="group.providerKind" class="space-y-3">
        <div class="space-y-1">
          <h3 class="font-medium">{{ group.providerName }}</h3>
          <p class="text-sm text-muted-foreground">{{ t(group.noticeKey) }}</p>
        </div>
        <div class="grid gap-3 md:grid-cols-2">
          <article
            v-for="model in group.models"
            :key="model.modelId"
            class="space-y-3 rounded-lg border p-4"
            :data-testid="`free-model-offer-${model.modelId}`"
          >
            <div class="flex items-start justify-between gap-3">
              <div class="min-w-0 space-y-1">
                <h4 class="font-medium">{{ model.modelName }}</h4>
                <code class="break-all text-sm">{{ model.modelId }}</code>
              </div>
              <span class="shrink-0 rounded-full bg-muted px-2 py-1 text-xs">{{ t("freeModels.freeTier") }}</span>
            </div>
            <p class="text-xs text-muted-foreground">{{ t("freeModels.verifiedAt", {date: model.verifiedAt}) }}</p>
            <div class="flex flex-wrap gap-3 text-sm">
              <a :href="model.sourceUrl" rel="noopener noreferrer" target="_blank" class="underline">
                {{ t("freeModels.source") }}
              </a>
              <a v-if="model.modelUrl" :href="model.modelUrl" rel="noopener noreferrer" target="_blank" class="underline">
                {{ t("freeModels.modelDetails") }}
              </a>
            </div>
          </article>
        </div>
      </div>
    </section>

    <section v-if="showPromotional && promotionalCredits.length > 0" class="space-y-4" data-testid="free-models-promotional">
      <h2 class="text-xl font-semibold">{{ t("freeModels.categories.promotional") }}</h2>
      <article
        v-for="offer in promotionalCredits"
        :key="offer.providerKind"
        class="space-y-3 rounded-lg border p-4"
        :data-testid="`free-model-promotion-${offer.providerKind}`"
      >
        <h3 class="font-medium">{{ providerName(offer.providerKind) }}</h3>
        <p>{{ t("freeModels.cerebrasCredit", {amount: offer.creditUsd, days: offer.expiresAfterDays}) }}</p>
        <p class="text-sm text-muted-foreground">{{ t("freeModels.verifiedAt", {date: offer.verifiedAt}) }}</p>
        <a :href="offer.sourceUrl" rel="noopener noreferrer" target="_blank" class="text-sm underline">
          {{ t("freeModels.source") }}
        </a>
      </article>
    </section>

    <section v-if="showLocal" class="space-y-4" data-testid="free-models-local">
      <div class="space-y-1">
        <h2 class="text-xl font-semibold">{{ t("freeModels.categories.local") }}</h2>
        <p class="text-sm text-muted-foreground">{{ t("freeModels.localDescription") }}</p>
        <p class="text-sm text-muted-foreground">{{ t("freeModels.localVerificationNotice") }}</p>
      </div>
      <ErrorBanner v-if="localModelsError" :message="t('freeModels.localError')">
        <button class="shrink-0 cursor-pointer text-xs underline" type="button" @click="fetchLocalModels">
          {{ t("freeModels.retry") }}
        </button>
      </ErrorBanner>
      <LoadingState v-if="localModelsLoading && availableLocalModels.length === 0" :message="t('freeModels.loadingLocal')"/>
      <EmptyState v-else-if="showLocalEmpty" :title="t('freeModels.localEmptyTitle')" :description="t('freeModels.localEmptyDescription')">
        <template #actions>
          <RouterLink class="text-sm underline" :to="{name: 'Providers'}">
            {{ t("freeModels.configureOllama") }}
          </RouterLink>
        </template>
      </EmptyState>
      <div v-else-if="localModels.length > 0" class="grid gap-3 md:grid-cols-2">
        <article
          v-for="model in localModels"
          :key="`${model.providerId}:${model.modelId}`"
          class="space-y-2 rounded-lg border p-4"
          :data-testid="`free-local-model-${model.providerId}-${model.modelId}`"
        >
          <h3 class="font-medium">{{ model.modelId }}</h3>
          <p class="text-sm text-muted-foreground">{{ t("freeModels.localProvider", {provider: model.providerName}) }}</p>
          <a class="text-sm underline" href="https://ollama.com/library" rel="noopener noreferrer" target="_blank">
            {{ t("freeModels.ollamaLibrary") }}
          </a>
        </article>
      </div>
    </section>

    <EmptyState v-if="showNoResults" :title="t('freeModels.noResults')"/>
  </div>
</template>
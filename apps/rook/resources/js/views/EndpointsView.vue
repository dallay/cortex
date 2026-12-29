<script lang="ts" setup>
import { Code2, Globe, RotateCcw, Settings } from "@lucide/vue";
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import CopyButton from "@/components/CopyButton.vue";
import MethodBadge from "@/components/MethodBadge.vue";
import PageHeader from "@/components/PageHeader.vue";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { useBaseUrl } from "@/composables/useBaseUrl";
import { endpointsConfig } from "@/config/endpoints";
import {
	buildQuickstartSnippets,
	type QuickstartTab,
} from "@/lib/quickstartSnippets";

const { t } = useI18n();
const { baseUrl, fullBaseUrl, isOverridden, setOverride, clearOverride } =
	useBaseUrl();

const isEditingBaseUrl = ref(false);
const draftBaseUrl = ref("");
const activeTab = ref<QuickstartTab>("curl");

function startBaseUrlEdit() {
	draftBaseUrl.value = baseUrl.value;
	isEditingBaseUrl.value = true;
}

function cancelBaseUrlEdit() {
	isEditingBaseUrl.value = false;
	draftBaseUrl.value = "";
}

function saveBaseUrlEdit() {
	const trimmed = draftBaseUrl.value.trim();
	if (trimmed === "") {
		clearOverride();
	} else {
		setOverride(trimmed.replace(/\/v1\/?$/, "").replace(/\/+$/, ""));
	}
	isEditingBaseUrl.value = false;
}

function resetBaseUrl() {
	clearOverride();
	isEditingBaseUrl.value = false;
	draftBaseUrl.value = "";
}

const categories = [
	{ key: "core", labelKey: "endpoints.categories.core" },
	{ key: "utility", labelKey: "endpoints.categories.utility" },
] as const;

const quickstartSnippets = computed(() =>
	buildQuickstartSnippets({ fullBaseUrl: fullBaseUrl.value }),
);

const quickstartTabs: ReadonlyArray<{
	value: QuickstartTab;
	labelKey: string;
}> = [
	{ value: "curl", labelKey: "endpoints.quickstart.tabs.curl" },
	{ value: "python", labelKey: "endpoints.quickstart.tabs.python" },
	{ value: "typescript", labelKey: "endpoints.quickstart.tabs.typescript" },
	{ value: "anthropic", labelKey: "endpoints.quickstart.tabs.anthropic" },
];
</script>

<template>
  <div class="space-y-6">
    <PageHeader
      :description="t('endpoints.description')"
      :title="t('endpoints.title')"
    />

    <!-- Base URL Card -->
    <div class="rounded-lg border bg-card text-card-foreground shadow-sm">
      <div class="flex flex-row items-center justify-between p-4">
        <div class="flex items-center gap-2">
          <Globe class="h-4 w-4 text-muted-foreground"/>
          <span class="text-sm font-medium">{{ t("endpoints.baseUrl") }}</span>
          <span v-if="isOverridden" class="text-xs text-muted-foreground">
            ({{ t("endpoints.customBadge") }})
          </span>
        </div>
        <div class="flex items-center gap-2">
          <Button
            v-if="isOverridden && !isEditingBaseUrl"
            data-testid="base-url-reset"
            size="sm"
            type="button"
            variant="ghost"
            @click="resetBaseUrl"
          >
            <RotateCcw class="mr-1 h-3 w-3"/>
            {{ t("endpoints.resetBaseUrl") }}
          </Button>
          <Button
            v-if="!isEditingBaseUrl"
            data-testid="base-url-edit"
            size="sm"
            type="button"
            variant="ghost"
            @click="startBaseUrlEdit"
          >
            <Settings class="mr-1 h-3 w-3"/>
            {{ t("common.edit") }}
          </Button>
        </div>
      </div>
      <div class="px-4 pb-4 pt-0 space-y-2">
        <form
          v-if="isEditingBaseUrl"
          class="flex flex-wrap items-center gap-2"
          data-testid="base-url-form"
          @submit.prevent="saveBaseUrlEdit"
        >
          <Input
            v-model="draftBaseUrl"
            :aria-label="t('endpoints.baseUrl')"
            :placeholder="t('endpoints.baseUrlPlaceholder')"
            class="flex-1 min-w-60 font-mono text-sm"
            data-testid="base-url-input"
            type="url"
          />
          <Button data-testid="base-url-save" size="sm" type="submit">
            {{ t("common.save") }}
          </Button>
          <Button
            data-testid="base-url-cancel"
            size="sm"
            type="button"
            variant="outline"
            @click="cancelBaseUrlEdit"
          >
            {{ t("common.cancel") }}
          </Button>
        </form>
        <div
          v-else
          class="flex items-center justify-between rounded-md border bg-muted/50 px-3 py-2 font-mono text-sm"
        >
          <span class="truncate" data-testid="base-url-value">{{ fullBaseUrl }}</span>
          <CopyButton :text="fullBaseUrl"/>
        </div>
        <p v-if="isOverridden" class="text-xs text-muted-foreground">
          {{ t("endpoints.customUrlHint") }}
        </p>
        <p v-else class="text-xs text-muted-foreground">
          {{ t("endpoints.autoDetectedHint") }}
        </p>
      </div>
    </div>

    <!-- SDK Quickstart Card -->
    <div
      class="rounded-lg border bg-card text-card-foreground shadow-sm"
      data-testid="quickstart-card"
    >
      <div class="flex items-center gap-2 p-4 pb-2">
        <Code2 class="h-4 w-4 text-muted-foreground"/>
        <div>
          <h2 class="text-sm font-medium">{{ t("endpoints.quickstart.title") }}</h2>
          <p class="text-xs text-muted-foreground">
            {{ t("endpoints.quickstart.description") }}
          </p>
        </div>
      </div>
      <div class="p-4 pt-2">
        <Tabs v-model="activeTab" class="w-full">
          <TabsList class="flex flex-wrap">
            <TabsTrigger
              v-for="tab in quickstartTabs"
              :key="tab.value"
              :data-testid="`quickstart-tab-${tab.value}`"
              :value="tab.value"
            >
              {{ t(tab.labelKey) }}
            </TabsTrigger>
          </TabsList>
          <TabsContent
            v-for="tab in quickstartTabs"
            :key="tab.value"
            :value="tab.value"
            class="mt-3"
          >
            <div class="relative rounded-md border bg-muted/50 p-3">
              <div class="absolute right-2 top-2">
                <CopyButton :value="quickstartSnippets[tab.value]"/>
              </div>
              <pre
                class="overflow-x-auto pr-10 font-mono text-xs leading-relaxed"
                :data-testid="`quickstart-code-${tab.value}`"
              ><code>{{ quickstartSnippets[tab.value] }}</code></pre>
            </div>
          </TabsContent>
        </Tabs>
      </div>
    </div>

    <!-- Endpoint Categories -->
    <div v-for="category in categories" :key="category.key" class="space-y-3">
      <h2 class="text-sm font-semibold uppercase tracking-wide text-muted-foreground">
        {{ t(category.labelKey) }}
      </h2>
      <div class="rounded-lg border bg-card text-card-foreground shadow-sm overflow-hidden">
        <div class="divide-y">
          <div
            v-for="endpoint in endpointsConfig[category.key]"
            :key="endpoint.path"
            class="flex items-center justify-between px-4 py-3 hover:bg-muted/50"
            data-testid="endpoint-row"
          >
            <div class="flex items-center gap-4 min-w-0 flex-1">
              <MethodBadge :method="endpoint.method"/>
              <span class="font-mono text-sm truncate">{{ endpoint.path }}</span>
            </div>
            <div class="flex items-center gap-3 shrink-0">
              <span class="text-sm text-muted-foreground hidden sm:block">
                {{ t(endpoint.descriptionKey) }}
              </span>
              <CopyButton :text="fullBaseUrl + endpoint.path"/>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

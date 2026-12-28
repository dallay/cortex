<script lang="ts" setup>
import {Globe, Play, RotateCcw, Settings, Terminal} from "@lucide/vue";
import {computed, ref} from "vue";
import {useI18n} from "vue-i18n";
import {useRouter} from "vue-router";
import CopyButton from "@/components/CopyButton.vue";
import MethodBadge from "@/components/MethodBadge.vue";
import PageHeader from "@/components/PageHeader.vue";
import {Button} from "@/components/ui/button";
import {Input} from "@/components/ui/input";
import {Label} from "@/components/ui/label";
import {Tabs, TabsContent, TabsList, TabsTrigger} from "@/components/ui/tabs";
import {useBaseUrl} from "@/composables/useBaseUrl";
import {endpointsConfig} from "@/config/endpoints";

const {t} = useI18n();
const router = useRouter();
const {baseUrl, fullBaseUrl, isOverridden, setOverride, clearOverride} = useBaseUrl();

const isEditingBaseUrl = ref(false);
const baseUrlDraft = ref("");
const activeQuickstartTab = ref("curl");

function startEditingBaseUrl() {
  baseUrlDraft.value = fullBaseUrl.value;
  isEditingBaseUrl.value = true;
}

function cancelEditingBaseUrl() {
  isEditingBaseUrl.value = false;
  baseUrlDraft.value = "";
}

function saveBaseUrl() {
  const trimmed = baseUrlDraft.value.trim();
  if (!trimmed) {
    clearOverride();
  } else {
    setOverride(trimmed.replace(/\/+$/, "").replace(/\/v1$/, ""));
  }
  isEditingBaseUrl.value = false;
}

function resetBaseUrl() {
  clearOverride();
  isEditingBaseUrl.value = false;
}

function openPlayground() {
  if (router?.push) {
    void router.push({name: "Playground"});
  } else {
    window.location.assign("/dashboard/playground");
  }
}

const categories = [
  {key: "core", labelKey: "endpoints.categories.core"},
  {key: "utility", labelKey: "endpoints.categories.utility"},
] as const;

const quickstartSnippets = computed(() => {
  const v1Url = fullBaseUrl.value;
  const rootUrl = baseUrl.value;
  return [
    {
      id: "curl",
      label: t("endpoints.quickstart.tabs.curl"),
      code: `curl ${v1Url}/chat/completions \\
  -H "Content-Type: application/json" \\
  -H "Authorization: Bearer $ROOK_API_KEY" \\
  -d '{
    "model": "gpt-4o",
    "messages": [{"role": "user", "content": "Hello from Rook!"}]
  }'`,
    },
    {
      id: "python",
      label: t("endpoints.quickstart.tabs.python"),
      code: `import os
from openai import OpenAI

client = OpenAI(
    base_url="${v1Url}",
    api_key=os.environ["ROOK_API_KEY"],
)

response = client.chat.completions.create(
    model="gpt-4o",
    messages=[{"role": "user", "content": "Hello from Rook!"}],
)
print(response.choices[0].message.content)`,
    },
    {
      id: "typescript",
      label: t("endpoints.quickstart.tabs.typescript"),
      code: `import OpenAI from "openai";

const client = new OpenAI({
  baseURL: "${v1Url}",
  apiKey: process.env.ROOK_API_KEY,
});

const response = await client.chat.completions.create({
  model: "gpt-4o",
  messages: [{ role: "user", content: "Hello from Rook!" }],
});
console.log(response.choices[0]?.message?.content);`,
    },
    {
      id: "anthropic",
      label: t("endpoints.quickstart.tabs.anthropic"),
      code: `import Anthropic from "@anthropic-ai/sdk";

const client = new Anthropic({
  baseURL: "${rootUrl}",
  apiKey: process.env.ROOK_API_KEY,
});

const message = await client.messages.create({
  model: "claude-3-5-sonnet-latest",
  max_tokens: 512,
  messages: [{ role: "user", content: "Hello from Rook!" }],
});
console.log(message.content);`,
    },
  ];
});
</script>

<template>
  <div class="space-y-6">
    <PageHeader
      :description="t('endpoints.description')"
      :title="t('endpoints.title')"
    >
      <Button
        data-testid="endpoints-open-playground"
        size="sm"
        type="button"
        variant="outline"
        @click="openPlayground"
      >
        <Play class="mr-1.5 h-3.5 w-3.5"/>
        {{ t("endpoints.openPlayground") }}
      </Button>
    </PageHeader>

    <!-- Base URL Card -->
    <div class="rounded-lg border bg-card text-card-foreground shadow-sm">
      <div class="flex flex-row items-center justify-between p-4">
        <div class="flex items-center gap-2">
          <Globe class="h-4 w-4 text-muted-foreground"/>
          <span class="text-sm font-medium">{{ t("endpoints.baseUrl") }}</span>
          <span v-if="isOverridden" class="text-xs text-muted-foreground">
            ({{ t("endpoints.baseUrlEdit.customBadge") }})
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
            {{ t("endpoints.baseUrlEdit.reset") }}
          </Button>
          <Button
            v-if="!isEditingBaseUrl"
            data-testid="base-url-edit"
            size="sm"
            type="button"
            variant="ghost"
            @click="startEditingBaseUrl"
          >
            <Settings class="mr-1 h-3 w-3"/>
            {{ t("common.edit") }}
          </Button>
        </div>
      </div>

      <div class="px-4 pb-4 pt-0 space-y-3">
        <form
          v-if="isEditingBaseUrl"
          class="flex flex-col gap-2 sm:flex-row sm:items-center"
          data-testid="base-url-edit-form"
          @submit.prevent="saveBaseUrl"
        >
          <Label class="sr-only" for="endpoints-base-url-input">
            {{ t("endpoints.baseUrlEdit.inputLabel") }}
          </Label>
          <Input
            id="endpoints-base-url-input"
            v-model="baseUrlDraft"
            :placeholder="t('endpoints.baseUrlEdit.placeholder')"
            class="font-mono text-sm flex-1"
            data-testid="base-url-input"
            type="url"
            @keydown.escape="cancelEditingBaseUrl"
          />
          <div class="flex items-center gap-2 shrink-0">
            <Button data-testid="base-url-save" size="sm" type="submit">
              {{ t("common.save") }}
            </Button>
            <Button
              data-testid="base-url-cancel"
              size="sm"
              type="button"
              variant="outline"
              @click="cancelEditingBaseUrl"
            >
              {{ t("common.cancel") }}
            </Button>
          </div>
        </form>

        <div
          v-else
          class="flex items-center justify-between rounded-md border bg-muted/50 px-3 py-2 font-mono text-sm"
        >
          <span class="truncate" data-testid="base-url-value">{{ fullBaseUrl }}</span>
          <CopyButton :text="fullBaseUrl"/>
        </div>

        <p v-if="isOverridden" class="text-xs text-muted-foreground">
          {{ t("endpoints.baseUrlEdit.customHint") }}
        </p>
        <p v-else class="text-xs text-muted-foreground">
          {{ t("endpoints.baseUrlEdit.autoDetectedHint") }}
        </p>
      </div>
    </div>

    <!-- SDK Quickstart Snippets -->
    <div
      class="rounded-lg border bg-card text-card-foreground shadow-sm"
      data-testid="endpoints-quickstart"
    >
      <div class="flex items-center justify-between border-b p-4">
        <div class="flex items-center gap-2">
          <Terminal class="h-4 w-4 text-muted-foreground"/>
          <div>
            <h2 class="text-sm font-semibold">{{ t("endpoints.quickstart.title") }}</h2>
            <p class="text-xs text-muted-foreground">
              {{ t("endpoints.quickstart.description") }}
            </p>
          </div>
        </div>
      </div>

      <div class="p-4">
        <Tabs v-model="activeQuickstartTab" default-value="curl">
          <TabsList class="mb-3">
            <TabsTrigger
              v-for="snippet in quickstartSnippets"
              :key="snippet.id"
              :data-testid="`quickstart-tab-${snippet.id}`"
              :value="snippet.id"
            >
              {{ snippet.label }}
            </TabsTrigger>
          </TabsList>

          <TabsContent
            v-for="snippet in quickstartSnippets"
            :key="snippet.id"
            :value="snippet.id"
          >
            <div class="relative rounded-md border bg-muted/50">
              <div class="absolute right-2 top-2">
                <CopyButton :text="snippet.code"/>
              </div>
              <pre
                :data-testid="`quickstart-code-${snippet.id}`"
                class="overflow-x-auto p-4 pr-12 font-mono text-xs leading-relaxed"
              ><code>{{ snippet.code }}</code></pre>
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

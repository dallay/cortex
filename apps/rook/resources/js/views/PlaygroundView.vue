<script lang="ts" setup>
import {
	AlertCircle,
	Play,
	RotateCcw,
	Square,
	Terminal,
} from "@lucide/vue";
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute } from "vue-router";
import CopyButton from "@/components/CopyButton.vue";
import ErrorBanner from "@/components/ErrorBanner.vue";
import PageHeader from "@/components/PageHeader.vue";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
	Card,
	CardContent,
	CardDescription,
	CardFooter,
	CardHeader,
	CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
	NativeSelect,
	NativeSelectOptGroup,
	NativeSelectOption,
} from "@/components/ui/native-select";
import { Textarea } from "@/components/ui/textarea";
import { useApiKeys } from "@/composables/useApiKeys";
import { useAvailableModels } from "@/composables/useAvailableModels";
import { useCombos } from "@/composables/useCombos";
import {
	PlaygroundApiError,
	type PlaygroundChatMessage,
	type PlaygroundTokenUsage,
	useApi,
} from "@/lib/api";

const { t } = useI18n();
const route = useRoute();
const api = useApi();

const {
	modelsByProvider,
	loading: loadingModels,
	error: modelsError,
	providersError,
	fetch: fetchModels,
	fetchProviders,
} = useAvailableModels();
const {
	combos,
	aliasesByComboId,
	aliasError,
	loading: loadingCombos,
	error: combosError,
	fetch: fetchCombos,
	fetchAliases,
} = useCombos();
const {
	apiKeys,
	loading: loadingKeys,
	error: apiKeysError,
	fetch: fetchApiKeys,
} = useApiKeys();

const initialLoadComplete = ref(false);

const selectedTarget = ref("");
const selectedApiKeyId = ref("");
const systemPrompt = ref("");
const userPrompt = ref("");
const temperature = ref("0.7");
const maxTokens = ref("512");
const streamEnabled = ref(true);

const running = ref(false);
const responseText = ref("");
const responseStatus = ref<number | null>(null);
const responseLatencyMs = ref<number | null>(null);
const resolvedModel = ref<string | null>(null);
const tokenUsage = ref<PlaygroundTokenUsage | null>(null);
const errorMessage = ref<string | null>(null);
const errorCode = ref<string | null>(null);

let activeController: AbortController | null = null;

interface ComboOption {
	value: string;
	label: string;
	comboId: string;
}

const comboOptions = computed<ComboOption[]>(() =>
	combos.value.map((combo) => {
		const firstAlias = aliasesByComboId.value[combo.id]?.[0]?.alias;
		const value = firstAlias ?? combo.name;
		const label = firstAlias ? `${combo.name} (${firstAlias})` : combo.name;
		return { value, label, comboId: combo.id };
	}),
);

const allKnownTargetValues = computed(() => {
	const values = new Set<string>();
	for (const option of comboOptions.value) {
		values.add(option.value);
	}
	for (const group of modelsByProvider.value) {
		for (const model of group.models) {
			values.add(`${group.provider.providerKind}/${model}`);
		}
	}
	return values;
});

const hasCustomSelectedTarget = computed(
	() =>
		selectedTarget.value.length > 0 &&
		!allKnownTargetValues.value.has(selectedTarget.value),
);

const activeApiKeys = computed(() =>
	apiKeys.value.filter((key) => key.isActive && !key.revokedAt),
);

const hasUnknownSelectedKey = computed(
	() =>
		selectedApiKeyId.value.length > 0 &&
		!activeApiKeys.value.some((key) => key.id === selectedApiKeyId.value),
);

const loadErrors = computed(() => {
	const errors = [
		providersError.value,
		modelsError.value,
		combosError.value,
		apiKeysError.value,
		...Object.values(aliasError.value),
	].filter((msg): msg is string => Boolean(msg));
	return [...new Set(errors)];
});

const loadErrorMessage = computed(() =>
	loadErrors.value.length > 0 ? loadErrors.value.join(" · ") : null,
);

const hasNoTargets = computed(
	() =>
		initialLoadComplete.value &&
		!loadingModels.value &&
		!loadingCombos.value &&
		!loadErrorMessage.value &&
		modelsByProvider.value.length === 0 &&
		comboOptions.value.length === 0,
);

const canSend = computed(
	() =>
		!running.value &&
		selectedTarget.value.trim().length > 0 &&
		userPrompt.value.trim().length > 0,
);

const statusBadgeVariant = computed(() => {
	if (responseStatus.value === null) return "secondary" as const;
	if (responseStatus.value >= 200 && responseStatus.value < 300) {
		return "outline" as const;
	}
	return "destructive" as const;
});

const statusBadgeClass = computed(() => {
	if (
		responseStatus.value !== null &&
		responseStatus.value >= 200 &&
		responseStatus.value < 300
	) {
		return "border-emerald-200 bg-emerald-100 text-emerald-800 dark:border-emerald-800 dark:bg-emerald-950/60 dark:text-emerald-300";
	}
	return "";
});

function applyQueryParams() {
	const queryModel = route.query.model;
	if (typeof queryModel === "string" && queryModel.trim().length > 0) {
		selectedTarget.value = queryModel.trim();
	}
	const queryApiKeyId = route.query.apiKeyId;
	if (typeof queryApiKeyId === "string" && queryApiKeyId.trim().length > 0) {
		selectedApiKeyId.value = queryApiKeyId.trim();
	}
}

function ensureDefaultTarget() {
	if (selectedTarget.value.trim().length > 0) return;
	const firstCombo = comboOptions.value[0];
	if (firstCombo) {
		selectedTarget.value = firstCombo.value;
		return;
	}
	const firstGroup = modelsByProvider.value[0];
	const firstModel = firstGroup?.models[0];
	if (firstGroup && firstModel) {
		selectedTarget.value = `${firstGroup.provider.providerKind}/${firstModel}`;
	}
}

watch(
	() => [route.query.model, route.query.apiKeyId],
	() => {
		applyQueryParams();
	},
);

async function loadInitialData() {
	applyQueryParams();
	await Promise.all([
		fetchProviders(),
		fetchModels(),
		fetchCombos(),
		fetchApiKeys(100, 0),
	]);
	await Promise.all(combos.value.map((combo) => fetchAliases(combo.id)));
	initialLoadComplete.value = true;
	ensureDefaultTarget();
}

function resetOutput() {
	responseText.value = "";
	responseStatus.value = null;
	responseLatencyMs.value = null;
	resolvedModel.value = null;
	tokenUsage.value = null;
	errorMessage.value = null;
	errorCode.value = null;
}

function stopRequest() {
	activeController?.abort();
	activeController = null;
	running.value = false;
}

async function handleSend() {
	if (!canSend.value) return;
	resetOutput();

	const messages: PlaygroundChatMessage[] = [];
	if (systemPrompt.value.trim().length > 0) {
		messages.push({ role: "system", content: systemPrompt.value.trim() });
	}
	messages.push({ role: "user", content: userPrompt.value.trim() });

	const parsedTemp = Number(temperature.value);
	const parsedMaxTokens = Number(maxTokens.value);
	const matchedCombo = comboOptions.value.find(
		(option) => option.value === selectedTarget.value,
	);

	const payload = {
		model: selectedTarget.value.trim(),
		messages,
		...(Number.isFinite(parsedTemp) && temperature.value.trim() !== ""
			? { temperature: parsedTemp }
			: {}),
		...(Number.isInteger(parsedMaxTokens) && parsedMaxTokens > 0
			? { max_tokens: parsedMaxTokens }
			: {}),
		...(selectedApiKeyId.value ? { apiKeyId: selectedApiKeyId.value } : {}),
		...(matchedCombo && !matchedCombo.value.startsWith("rook/")
			? { comboId: matchedCombo.comboId }
			: {}),
	};

	activeController = new AbortController();
	running.value = true;

	try {
		if (streamEnabled.value) {
			const summary = await api.playgroundChatStream(
				payload,
				{
					onDelta: (delta) => {
						responseText.value += delta;
					},
				},
				activeController.signal,
			);
			responseStatus.value = summary.status;
			responseLatencyMs.value = summary.latencyMs;
			resolvedModel.value = summary.model;
			tokenUsage.value = summary.usage;
		} else {
			const result = await api.playgroundChat(payload, activeController.signal);
			responseStatus.value = result.status;
			responseLatencyMs.value = result.latencyMs;
			resolvedModel.value = result.response.model;
			tokenUsage.value = result.response.usage ?? null;
			responseText.value =
				result.response.choices?.[0]?.message?.content ?? "";
		}
	} catch (err) {
		if (err instanceof DOMException && err.name === "AbortError") {
			return;
		}
		if (err instanceof PlaygroundApiError) {
			responseStatus.value = err.status;
			responseLatencyMs.value = err.latencyMs;
			errorCode.value = err.code;
			errorMessage.value = err.message;
		} else {
			errorMessage.value =
				err instanceof Error ? err.message : t("errors.requestFailed");
		}
	} finally {
		running.value = false;
		activeController = null;
	}
}

onMounted(loadInitialData);
onBeforeUnmount(() => {
	activeController?.abort();
});
</script>

<template>
  <div class="space-y-6">
    <PageHeader
      :description="t('playground.description')"
      :title="t('playground.title')"
    />

    <ErrorBanner
      v-if="loadErrorMessage"
      :message="loadErrorMessage"
      :on-retry="loadInitialData"
      data-testid="playground-load-error"
    />

    <div class="grid gap-6 lg:grid-cols-12">
      <!-- Request Composer -->
      <Card class="lg:col-span-5">
        <CardHeader>
          <CardTitle class="flex items-center gap-2 text-base">
            <Terminal class="h-4 w-4 text-muted-foreground"/>
            {{ t("playground.requestTitle") }}
          </CardTitle>
          <CardDescription>
            {{ t("playground.requestDescription") }}
          </CardDescription>
        </CardHeader>
        <CardContent class="space-y-4">
          <!-- Target Model / Combo -->
          <div class="space-y-1.5">
            <Label for="playground-target">{{ t("playground.targetLabel") }}</Label>
            <NativeSelect
              id="playground-target"
              v-model="selectedTarget"
              class="w-full"
              data-testid="playground-target-select"
            >
              <NativeSelectOption value="" disabled>
                {{
                  loadingModels || loadingCombos
                    ? t("common.loading")
                    : t("playground.targetPlaceholder")
                }}
              </NativeSelectOption>
              <NativeSelectOption
                v-if="hasCustomSelectedTarget"
                :value="selectedTarget"
              >
                {{ selectedTarget }}
              </NativeSelectOption>
              <NativeSelectOptGroup
                v-if="comboOptions.length > 0"
                :label="t('playground.combosGroup')"
              >
                <NativeSelectOption
                  v-for="combo in comboOptions"
                  :key="combo.comboId"
                  :value="combo.value"
                >
                  {{ combo.label }}
                </NativeSelectOption>
              </NativeSelectOptGroup>
              <NativeSelectOptGroup
                v-for="group in modelsByProvider"
                :key="group.provider.id"
                :label="group.provider.name"
              >
                <NativeSelectOption
                  v-for="model in group.models"
                  :key="`${group.provider.id}-${model}`"
                  :value="`${group.provider.providerKind}/${model}`"
                >
                  {{ model }}
                </NativeSelectOption>
              </NativeSelectOptGroup>
            </NativeSelect>
            <Alert
              v-if="hasNoTargets"
              data-testid="playground-empty-targets"
            >
              <AlertCircle class="h-4 w-4"/>
              <AlertTitle>{{ t("playground.noTargetsTitle") }}</AlertTitle>
              <AlertDescription class="space-y-2">
                <p>{{ t("playground.noTargetsDescription") }}</p>
                <a
                  class="inline-flex items-center font-medium text-primary underline underline-offset-4 hover:text-primary/80"
                  data-testid="playground-providers-link"
                  href="/dashboard/providers"
                >
                  {{ t("playground.configureProviders") }}
                </a>
              </AlertDescription>
            </Alert>
          </div>

          <!-- Optional API Key Restriction -->
          <div class="space-y-1.5">
            <Label for="playground-api-key">{{ t("playground.apiKeyLabel") }}</Label>
            <NativeSelect
              id="playground-api-key"
              v-model="selectedApiKeyId"
              class="w-full"
              data-testid="playground-api-key-select"
            >
              <NativeSelectOption value="">
                {{
                  loadingKeys
                    ? t("common.loading")
                    : t("playground.apiKeyNone")
                }}
              </NativeSelectOption>
              <NativeSelectOption
                v-if="hasUnknownSelectedKey"
                :value="selectedApiKeyId"
              >
                {{ selectedApiKeyId }}
              </NativeSelectOption>
              <NativeSelectOption
                v-for="key in activeApiKeys"
                :key="key.id"
                :value="key.id"
              >
                {{ key.label }} ({{ key.keyPrefix }}…)
              </NativeSelectOption>
            </NativeSelect>
            <p class="text-xs text-muted-foreground">
              {{ t("playground.apiKeyHint") }}
            </p>
          </div>

          <!-- System Prompt -->
          <div class="space-y-1.5">
            <Label for="playground-system">{{ t("playground.systemPromptLabel") }}</Label>
            <Textarea
              id="playground-system"
              v-model="systemPrompt"
              :placeholder="t('playground.systemPromptPlaceholder')"
              data-testid="playground-system-input"
              rows="2"
            />
          </div>

          <!-- User Prompt -->
          <div class="space-y-1.5">
            <Label for="playground-prompt">{{ t("playground.promptLabel") }}</Label>
            <Textarea
              id="playground-prompt"
              v-model="userPrompt"
              :placeholder="t('playground.promptPlaceholder')"
              data-testid="playground-prompt-input"
              rows="4"
              @keydown.ctrl.enter.prevent="handleSend"
              @keydown.meta.enter.prevent="handleSend"
            />
          </div>

          <!-- Parameters -->
          <div class="grid grid-cols-2 gap-3">
            <div class="space-y-1.5">
              <Label for="playground-temperature">{{ t("playground.temperatureLabel") }}</Label>
              <Input
                id="playground-temperature"
                v-model="temperature"
                data-testid="playground-temperature-input"
                max="2"
                min="0"
                step="0.1"
                type="number"
              />
            </div>
            <div class="space-y-1.5">
              <Label for="playground-max-tokens">{{ t("playground.maxTokensLabel") }}</Label>
              <Input
                id="playground-max-tokens"
                v-model="maxTokens"
                data-testid="playground-max-tokens-input"
                min="1"
                step="1"
                type="number"
              />
            </div>
          </div>

          <!-- Stream Toggle -->
          <div class="flex items-center gap-2 pt-1">
            <input
              id="playground-stream"
              v-model="streamEnabled"
              class="h-4 w-4 rounded border-input accent-primary"
              data-testid="playground-stream-toggle"
              type="checkbox"
            >
            <Label class="cursor-pointer font-normal" for="playground-stream">
              {{ t("playground.streamLabel") }}
            </Label>
          </div>
        </CardContent>
        <CardFooter class="flex items-center justify-between gap-2">
          <Button
            :disabled="running"
            data-testid="playground-clear"
            size="sm"
            type="button"
            variant="outline"
            @click="resetOutput"
          >
            <RotateCcw class="mr-1.5 h-3.5 w-3.5"/>
            {{ t("playground.clear") }}
          </Button>
          <div class="flex items-center gap-2">
            <Button
              v-if="running"
              data-testid="playground-stop"
              size="sm"
              type="button"
              variant="destructive"
              @click="stopRequest"
            >
              <Square class="mr-1.5 h-3.5 w-3.5"/>
              {{ t("playground.stop") }}
            </Button>
            <Button
              v-else
              :disabled="!canSend"
              data-testid="playground-send"
              size="sm"
              type="button"
              @click="handleSend"
            >
              <Play class="mr-1.5 h-3.5 w-3.5"/>
              {{ t("playground.send") }}
            </Button>
          </div>
        </CardFooter>
      </Card>

      <!-- Response Output -->
      <Card class="flex flex-col lg:col-span-7">
        <CardHeader class="flex flex-row items-center justify-between space-y-0">
          <div>
            <CardTitle class="text-base">{{ t("playground.responseTitle") }}</CardTitle>
            <CardDescription aria-atomic="true" aria-live="polite" role="status">
              {{ running ? t("playground.streamingStatus") : t("playground.responseDescription") }}
            </CardDescription>
          </div>
          <CopyButton v-if="responseText" :value="responseText"/>
        </CardHeader>
        <CardContent class="flex-1 space-y-4">
          <Alert
            v-if="errorMessage"
            data-testid="playground-error"
            variant="destructive"
          >
            <AlertCircle class="h-4 w-4"/>
            <AlertTitle>
              {{ errorCode ? `${t("playground.errorTitle")} (${errorCode})` : t("playground.errorTitle") }}
            </AlertTitle>
            <AlertDescription>{{ errorMessage }}</AlertDescription>
          </Alert>

          <div
            :aria-busy="running"
            class="min-h-64 rounded-md border bg-muted/40 p-4 font-mono text-sm whitespace-pre-wrap break-words"
            data-testid="playground-output"
          >
            <template v-if="responseText">{{ responseText }}</template>
            <span v-else class="text-muted-foreground">
              {{ running ? t("playground.waitingForTokens") : t("playground.emptyResponse") }}
            </span>
          </div>
        </CardContent>
        <CardFooter
          aria-live="polite"
          class="flex flex-wrap items-center gap-3 border-t pt-4 text-xs text-muted-foreground"
          data-testid="playground-metadata"
          role="status"
        >
          <div class="flex items-center gap-1.5">
            <span>{{ t("playground.metaStatus") }}:</span>
            <Badge
              :class="statusBadgeClass"
              :variant="statusBadgeVariant"
              data-testid="playground-status-badge"
            >
              {{ responseStatus !== null ? `HTTP ${responseStatus}` : "—" }}
            </Badge>
          </div>
          <div class="flex items-center gap-1.5">
            <span>{{ t("playground.metaLatency") }}:</span>
            <span class="font-mono text-foreground" data-testid="playground-latency">
              {{ responseLatencyMs !== null ? `${responseLatencyMs} ms` : "—" }}
            </span>
          </div>
          <div class="flex items-center gap-1.5">
            <span>{{ t("playground.metaModel") }}:</span>
            <span class="font-mono text-foreground" data-testid="playground-resolved-model">
              {{ resolvedModel ?? "—" }}
            </span>
          </div>
          <div v-if="tokenUsage" class="flex items-center gap-1.5" data-testid="playground-tokens">
            <span>{{ t("playground.metaTokens") }}:</span>
            <span class="font-mono text-foreground">
              {{ tokenUsage.prompt_tokens ?? 0 }} / {{ tokenUsage.completion_tokens ?? 0 }} ({{ tokenUsage.total_tokens ?? 0 }})
            </span>
          </div>
        </CardFooter>
      </Card>
    </div>
  </div>
</template>

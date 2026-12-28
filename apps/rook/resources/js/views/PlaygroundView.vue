<script lang="ts" setup>
import {
	AlertCircle,
	Clock,
	Cpu,
	KeyRound,
	Play,
	RotateCcw,
	Square,
} from "@lucide/vue";
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute } from "vue-router";
import CopyButton from "@/components/CopyButton.vue";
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
import { Textarea } from "@/components/ui/textarea";
import { useApiKeys } from "@/composables/useApiKeys";
import { useAvailableModels } from "@/composables/useAvailableModels";
import { useCombos } from "@/composables/useCombos";
import {
	type PlaygroundChatMessage,
	type PlaygroundChatRequest,
	type PlaygroundChatResponse,
	type PlaygroundChatUsage,
	type PlaygroundStreamChunk,
	useApi,
} from "@/lib/api";

const { t } = useI18n();
const route = useRoute();
const api = useApi();

const {
	groups: modelGroups,
	modelsByProvider,
	loading: loadingModels,
	fetch: fetchAvailableModels,
	fetchProviders,
} = useAvailableModels();
const {
	combos,
	aliasesByComboId,
	loading: loadingCombos,
	fetch: fetchCombos,
	fetchAliases,
} = useCombos();
const { apiKeys, loading: loadingApiKeys, fetch: fetchApiKeys } = useApiKeys();

function queryStringParam(value: unknown): string {
	if (typeof value === "string") return value.trim();
	if (Array.isArray(value) && typeof value[0] === "string") {
		return value[0].trim();
	}
	return "";
}

const selectedModel = ref(queryStringParam(route?.query?.model));
const selectedApiKeyId = ref(queryStringParam(route?.query?.apiKeyId));
const systemPrompt = ref("");
const userMessage = ref("");
const temperature = ref("0.7");
const maxTokens = ref("512");
const streamEnabled = ref(true);

const isRunning = ref(false);
const responseText = ref("");
const responseStatus = ref<number | null>(null);
const responseLatencyMs = ref<number | null>(null);
const resolvedModel = ref<string | null>(null);
const responseUsage = ref<PlaygroundChatUsage | null>(null);
const errorMessage = ref<string | null>(null);
const errorCode = ref<string | null>(null);

let activeController: AbortController | null = null;

interface TargetOption {
	value: string;
	label: string;
}

const comboTargetOptions = computed<TargetOption[]>(() => {
	const options: TargetOption[] = [];
	const seen = new Set<string>();
	for (const combo of combos.value) {
		const aliases = aliasesByComboId.value[combo.id] ?? [];
		const primaryAlias = aliases[0]?.alias;
		const targetValue = primaryAlias ?? combo.name;
		if (!seen.has(targetValue)) {
			seen.add(targetValue);
			options.push({
				value: targetValue,
				label: primaryAlias
					? `${combo.name} (${primaryAlias})`
					: combo.name,
			});
		}
	}
	return options;
});

const providerModelGroups = computed(() => {
	if (modelsByProvider.value.length > 0) {
		return modelsByProvider.value.map((entry) => ({
			id: entry.provider.id,
			name: entry.provider.name,
			models: entry.models,
		}));
	}
	return modelGroups.value.map((group) => ({
		id: group.providerId,
		name: group.providerName,
		models: group.models,
	}));
});

const knownTargets = computed(() => {
	const set = new Set<string>();
	for (const opt of comboTargetOptions.value) set.add(opt.value);
	for (const group of providerModelGroups.value) {
		for (const model of group.models) set.add(model);
	}
	return set;
});

const hasCustomTarget = computed(
	() =>
		selectedModel.value.length > 0 &&
		!knownTargets.value.has(selectedModel.value),
);

const activeApiKeys = computed(() =>
	apiKeys.value.filter((key) => key.isActive && !key.revokedAt),
);

const selectedApiKey = computed(
	() =>
		apiKeys.value.find((key) => key.id === selectedApiKeyId.value) ?? null,
);

const isLoadingTargets = computed(
	() => loadingModels.value || loadingCombos.value,
);

const canSubmit = computed(
	() =>
		!isRunning.value &&
		selectedModel.value.trim().length > 0 &&
		userMessage.value.trim().length > 0,
);

watch(
	() => route?.query,
	(query) => {
		const nextModel = queryStringParam(query?.model);
		if (nextModel) selectedModel.value = nextModel;
		const nextKeyId = queryStringParam(query?.apiKeyId);
		if (nextKeyId) selectedApiKeyId.value = nextKeyId;
	},
);

function pickDefaultTargetIfEmpty() {
	if (selectedModel.value.trim().length > 0) return;
	if (comboTargetOptions.value.length > 0) {
		selectedModel.value = comboTargetOptions.value[0].value;
		return;
	}
	const firstModel = providerModelGroups.value[0]?.models[0];
	if (firstModel) {
		selectedModel.value = firstModel;
	}
}

onMounted(async () => {
	await Promise.all([
		fetchProviders(),
		fetchAvailableModels(),
		fetchCombos(),
		fetchApiKeys(100, 0),
	]);
	await Promise.all(combos.value.map((combo) => fetchAliases(combo.id)));
	pickDefaultTargetIfEmpty();
});

onBeforeUnmount(() => {
	activeController?.abort();
	activeController = null;
});

function parseErrorPayload(raw: string): { code: string | null; message: string } {
	try {
		const parsed = JSON.parse(raw) as {
			error?: string | { code?: string | null; type?: string; message?: string };
			message?: string;
		};
		if (typeof parsed.error === "object" && parsed.error !== null) {
			return {
				code: parsed.error.code ?? parsed.error.type ?? null,
				message: parsed.error.message ?? raw,
			};
		}
		if (typeof parsed.error === "string") {
			return {
				code: parsed.error,
				message: parsed.message ?? parsed.error,
			};
		}
	} catch {
		// Fall through to raw text
	}
	return { code: null, message: raw || t("playground.errors.requestFailed") };
}

function parseOptionalNumber(raw: string): number | undefined {
	const trimmed = raw.trim();
	if (!trimmed) return undefined;
	const parsed = Number(trimmed);
	return Number.isFinite(parsed) ? parsed : undefined;
}

function buildPayload(): PlaygroundChatRequest {
	const messages: PlaygroundChatMessage[] = [];
	if (systemPrompt.value.trim()) {
		messages.push({ role: "system", content: systemPrompt.value.trim() });
	}
	messages.push({ role: "user", content: userMessage.value.trim() });

	const payload: PlaygroundChatRequest = {
		model: selectedModel.value.trim(),
		messages,
		stream: streamEnabled.value,
	};

	const parsedTemp = parseOptionalNumber(temperature.value);
	if (parsedTemp !== undefined) {
		payload.temperature = parsedTemp;
	}

	const parsedMaxTokens = parseOptionalNumber(maxTokens.value);
	if (parsedMaxTokens !== undefined && parsedMaxTokens > 0) {
		payload.max_tokens = Math.floor(parsedMaxTokens);
	}

	if (selectedApiKeyId.value.trim()) {
		payload.apiKeyId = selectedApiKeyId.value.trim();
	}

	return payload;
}

function applyStreamChunk(chunk: PlaygroundStreamChunk) {
	if (chunk.error) {
		errorCode.value = chunk.error.code ?? chunk.error.type ?? null;
		errorMessage.value =
			chunk.error.message ?? t("playground.errors.requestFailed");
		return;
	}
	if (chunk.model) {
		resolvedModel.value = chunk.model;
	}
	if (chunk.usage) {
		responseUsage.value = chunk.usage;
	}
	const delta = chunk.choices?.[0]?.delta?.content;
	if (typeof delta === "string" && delta.length > 0) {
		responseText.value += delta;
	}
}

async function consumeSseStream(response: Response) {
	const body = response.body;
	if (!body) {
		const fallback = await response.text();
		processSseLines(fallback);
		return;
	}
	const reader = body.getReader();
	const decoder = new TextDecoder();
	let buffer = "";

	while (true) {
		const { done, value } = await reader.read();
		if (done) break;
		buffer += decoder.decode(value, { stream: true });
		const lines = buffer.split(/\r?\n/);
		buffer = lines.pop() ?? "";
		for (const line of lines) {
			processSseLine(line);
		}
	}

	buffer += decoder.decode();
	if (buffer.trim()) {
		processSseLines(buffer);
	}
}

function processSseLines(text: string) {
	for (const line of text.split(/\r?\n/)) {
		processSseLine(line);
	}
}

function processSseLine(rawLine: string) {
	const line = rawLine.trim();
	if (!line.startsWith("data:")) return;
	const data = line.slice(5).trim();
	if (!data || data === "[DONE]") return;
	try {
		const chunk = JSON.parse(data) as PlaygroundStreamChunk;
		applyStreamChunk(chunk);
	} catch {
		// Ignore malformed SSE keep-alive fragments
	}
}

async function handleSend() {
	if (!canSubmit.value) return;

	activeController?.abort();
	const controller = new AbortController();
	activeController = controller;

	isRunning.value = true;
	responseText.value = "";
	responseStatus.value = null;
	responseLatencyMs.value = null;
	resolvedModel.value = null;
	responseUsage.value = null;
	errorMessage.value = null;
	errorCode.value = null;

	const startedAt = performance.now();

	try {
		const payload = buildPayload();
		const response = await api.sendPlaygroundChat(payload, controller.signal);
		responseStatus.value = response.status;

		if (!response.ok) {
			const rawError = await response.text().catch(() => "");
			const parsed = parseErrorPayload(rawError);
			errorCode.value = parsed.code;
			errorMessage.value = parsed.message;
			return;
		}

		const contentType = response.headers.get("content-type") ?? "";
		if (contentType.includes("text/event-stream")) {
			await consumeSseStream(response);
		} else {
			const data = (await response.json()) as PlaygroundChatResponse;
			if (data.error) {
				errorCode.value = data.error.code ?? data.error.type ?? null;
				errorMessage.value =
					data.error.message ?? t("playground.errors.requestFailed");
				return;
			}
			resolvedModel.value = data.model ?? payload.model;
			responseUsage.value = data.usage ?? null;
			responseText.value = data.choices?.[0]?.message?.content ?? "";
		}
	} catch (err) {
		if (err instanceof DOMException && err.name === "AbortError") {
			errorMessage.value = t("playground.errors.aborted");
		} else {
			errorMessage.value =
				err instanceof Error
					? err.message
					: t("playground.errors.requestFailed");
		}
	} finally {
		responseLatencyMs.value = Math.max(
			1,
			Math.round(performance.now() - startedAt),
		);
		if (activeController === controller) {
			activeController = null;
		}
		isRunning.value = false;
	}
}

function handleStop() {
	activeController?.abort();
}

function handleClear() {
	activeController?.abort();
	responseText.value = "";
	responseStatus.value = null;
	responseLatencyMs.value = null;
	resolvedModel.value = null;
	responseUsage.value = null;
	errorMessage.value = null;
	errorCode.value = null;
}

function handleComposerKeydown(event: KeyboardEvent) {
	if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
		event.preventDefault();
		void handleSend();
	}
}

const statusBadgeVariant = computed(() => {
	if (responseStatus.value === null) return "secondary" as const;
	if (responseStatus.value >= 200 && responseStatus.value < 300) {
		return "default" as const;
	}
	return "destructive" as const;
});
</script>

<template>
	<div class="space-y-6">
		<PageHeader
			:description="t('playground.description')"
			:title="t('playground.title')"
		/>

		<div class="grid gap-6 lg:grid-cols-12">
			<!-- Left column: request settings & composer -->
			<div class="space-y-4 lg:col-span-5">
				<Card>
					<CardHeader>
						<CardTitle class="text-base">{{ t("playground.configuration") }}</CardTitle>
						<CardDescription>
							{{ t("playground.configurationDescription") }}
						</CardDescription>
					</CardHeader>
					<CardContent class="space-y-4">
						<!-- Target selector -->
						<div class="space-y-2">
							<Label for="playground-target">{{ t("playground.targetLabel") }}</Label>
							<select
								id="playground-target"
								v-model="selectedModel"
								class="flex h-9 w-full rounded-md border border-input bg-transparent px-3 py-1 text-sm shadow-xs transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50"
								data-testid="playground-target-select"
								:disabled="isRunning"
							>
								<option value="" disabled>
									{{
										isLoadingTargets
											? t("common.loading")
											: t("playground.targetPlaceholder")
									}}
								</option>
								<option v-if="hasCustomTarget" :value="selectedModel">
									{{ selectedModel }}
								</option>
								<optgroup
									v-if="comboTargetOptions.length > 0"
									:label="t('playground.combosGroup')"
								>
									<option
										v-for="combo in comboTargetOptions"
										:key="`combo-${combo.value}`"
										:value="combo.value"
									>
										{{ combo.label }}
									</option>
								</optgroup>
								<optgroup
									v-for="group in providerModelGroups"
									:key="group.id"
									:label="group.name"
								>
									<option
										v-for="model in group.models"
										:key="`${group.id}-${model}`"
										:value="model"
									>
										{{ model }}
									</option>
								</optgroup>
							</select>
							<p
								v-if="!isLoadingTargets && comboTargetOptions.length === 0 && providerModelGroups.length === 0"
								class="text-xs text-muted-foreground"
							>
								{{ t("playground.noTargets") }}
							</p>
						</div>

						<!-- Optional API Key restriction selector -->
						<div class="space-y-2">
							<Label for="playground-api-key" class="flex items-center gap-1.5">
								<KeyRound class="h-3.5 w-3.5 text-muted-foreground" />
								{{ t("playground.apiKeyLabel") }}
							</Label>
							<select
								id="playground-api-key"
								v-model="selectedApiKeyId"
								class="flex h-9 w-full rounded-md border border-input bg-transparent px-3 py-1 text-sm shadow-xs transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50"
								data-testid="playground-api-key-select"
								:disabled="isRunning || loadingApiKeys"
							>
								<option value="">{{ t("playground.apiKeyNone") }}</option>
								<option
									v-for="key in activeApiKeys"
									:key="key.id"
									:value="key.id"
								>
									{{ key.label }} ({{ key.keyPrefix }}...)
								</option>
							</select>
							<p class="text-xs text-muted-foreground">
								{{ t("playground.apiKeyHint") }}
							</p>
							<div
								v-if="selectedApiKey"
								class="flex flex-wrap gap-1.5 pt-1"
								data-testid="playground-api-key-summary"
							>
								<Badge
									v-if="selectedApiKey.allowedModels.length > 0"
									variant="secondary"
								>
									{{ t("playground.allowedModelsCount", { count: selectedApiKey.allowedModels.length }) }}
								</Badge>
								<Badge
									v-if="selectedApiKey.allowedProviders.length > 0"
									variant="secondary"
								>
									{{ t("playground.allowedProvidersCount", { count: selectedApiKey.allowedProviders.length }) }}
								</Badge>
								<Badge
									v-if="selectedApiKey.spendingBudget"
									variant="secondary"
								>
									{{ t("playground.budgetEnforced") }}
								</Badge>
							</div>
						</div>

						<!-- System prompt -->
						<div class="space-y-2">
							<Label for="playground-system-prompt">
								{{ t("playground.systemPromptLabel") }}
							</Label>
							<Textarea
								id="playground-system-prompt"
								v-model="systemPrompt"
								:disabled="isRunning"
								:placeholder="t('playground.systemPromptPlaceholder')"
								data-testid="playground-system-prompt"
								rows="3"
							/>
						</div>

						<!-- Temperature & Max tokens -->
						<div class="grid grid-cols-2 gap-3">
							<div class="space-y-2">
								<Label for="playground-temperature">
									{{ t("playground.temperatureLabel") }}
								</Label>
								<Input
									id="playground-temperature"
									v-model="temperature"
									:disabled="isRunning"
									data-testid="playground-temperature"
									max="2"
									min="0"
									step="0.1"
									type="number"
								/>
							</div>
							<div class="space-y-2">
								<Label for="playground-max-tokens">
									{{ t("playground.maxTokensLabel") }}
								</Label>
								<Input
									id="playground-max-tokens"
									v-model="maxTokens"
									:disabled="isRunning"
									data-testid="playground-max-tokens"
									min="1"
									step="1"
									type="number"
								/>
							</div>
						</div>

						<!-- Streaming toggle -->
						<div class="flex items-center gap-2">
							<input
								id="playground-stream"
								v-model="streamEnabled"
								:disabled="isRunning"
								class="h-4 w-4 rounded border-input accent-primary"
								data-testid="playground-stream-toggle"
								type="checkbox"
							/>
							<Label for="playground-stream" class="cursor-pointer font-normal">
								{{ t("playground.streamLabel") }}
							</Label>
						</div>
					</CardContent>
				</Card>

				<!-- Prompt Composer -->
				<Card>
					<CardHeader>
						<CardTitle class="text-base">{{ t("playground.promptTitle") }}</CardTitle>
					</CardHeader>
					<CardContent class="space-y-3">
						<div class="space-y-2">
							<Label for="playground-message" class="sr-only">
								{{ t("playground.promptLabel") }}
							</Label>
							<Textarea
								id="playground-message"
								v-model="userMessage"
								:disabled="isRunning"
								:placeholder="t('playground.promptPlaceholder')"
								data-testid="playground-message-input"
								rows="4"
								@keydown="handleComposerKeydown"
							/>
						</div>
						<div class="flex items-center justify-between gap-2">
							<span class="text-xs text-muted-foreground">
								{{ t("playground.shortcutHint") }}
							</span>
							<div class="flex items-center gap-2">
								<Button
									:disabled="isRunning && !responseText && !errorMessage"
									data-testid="playground-clear"
									size="sm"
									type="button"
									variant="outline"
									@click="handleClear"
								>
									<RotateCcw class="mr-1.5 h-3.5 w-3.5" />
									{{ t("playground.clear") }}
								</Button>
								<Button
									v-if="isRunning"
									data-testid="playground-stop"
									size="sm"
									type="button"
									variant="destructive"
									@click="handleStop"
								>
									<Square class="mr-1.5 h-3.5 w-3.5" />
									{{ t("playground.stop") }}
								</Button>
								<Button
									v-else
									:disabled="!canSubmit"
									data-testid="playground-send"
									size="sm"
									type="button"
									@click="handleSend"
								>
									<Play class="mr-1.5 h-3.5 w-3.5" />
									{{ t("playground.send") }}
								</Button>
							</div>
						</div>
					</CardContent>
				</Card>
			</div>

			<!-- Right column: streamed response & metadata footer -->
			<Card class="flex flex-col lg:col-span-7">
				<CardHeader class="flex flex-row items-center justify-between space-y-0">
					<div>
						<CardTitle class="text-base">{{ t("playground.responseTitle") }}</CardTitle>
						<CardDescription>
							{{ t("playground.responseDescription") }}
						</CardDescription>
					</div>
					<CopyButton v-if="responseText" :value="responseText" />
				</CardHeader>

				<CardContent class="flex-1 space-y-4">
					<Alert
						v-if="errorMessage"
						data-testid="playground-error"
						role="alert"
						variant="destructive"
					>
						<AlertCircle class="h-4 w-4" />
						<AlertTitle>
							{{ errorCode ? `${t("playground.errorTitle")} (${errorCode})` : t("playground.errorTitle") }}
						</AlertTitle>
						<AlertDescription>{{ errorMessage }}</AlertDescription>
					</Alert>

					<div
						class="min-h-[260px] rounded-md border bg-muted/40 p-4 font-mono text-sm whitespace-pre-wrap break-words"
						data-testid="playground-response"
					>
						<template v-if="responseText">
							{{ responseText }}
						</template>
						<span v-else-if="isRunning" class="text-muted-foreground">
							{{ t("playground.streaming") }}
						</span>
						<span v-else class="text-muted-foreground">
							{{ t("playground.emptyResponse") }}
						</span>
					</div>
				</CardContent>

				<CardFooter
					class="flex flex-wrap items-center gap-3 border-t pt-4 text-xs text-muted-foreground"
					data-testid="playground-metadata"
				>
					<div class="flex items-center gap-1.5">
						<span>{{ t("playground.meta.status") }}:</span>
						<Badge
							v-if="responseStatus !== null"
							:variant="statusBadgeVariant"
							data-testid="playground-status-badge"
						>
							HTTP {{ responseStatus }}
						</Badge>
						<span v-else>—</span>
					</div>

					<div class="flex items-center gap-1">
						<Clock class="h-3.5 w-3.5" />
						<span>{{ t("playground.meta.latency") }}:</span>
						<span data-testid="playground-latency">
							{{ responseLatencyMs !== null ? `${responseLatencyMs} ms` : "—" }}
						</span>
					</div>

					<div v-if="resolvedModel" class="flex items-center gap-1">
						<Cpu class="h-3.5 w-3.5" />
						<span>{{ t("playground.meta.model") }}:</span>
						<code class="font-mono text-foreground" data-testid="playground-resolved-model">
							{{ resolvedModel }}
						</code>
					</div>

					<div
						v-if="responseUsage"
						class="flex items-center gap-1.5"
						data-testid="playground-usage"
					>
						<span>{{ t("playground.meta.tokens") }}:</span>
						<span class="font-mono text-foreground">
							{{
								t("playground.meta.tokenSummary", {
									prompt: responseUsage.prompt_tokens ?? 0,
									completion: responseUsage.completion_tokens ?? 0,
									total: responseUsage.total_tokens ?? 0,
								})
							}}
						</span>
					</div>
				</CardFooter>
			</Card>
		</div>
	</div>
</template>

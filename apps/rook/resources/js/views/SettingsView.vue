<script lang="ts" setup>
import { CheckCircle2, Info } from "@lucide/vue";
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useBaseUrl } from "@/composables/useBaseUrl";
import { useHealth } from "@/composables/useHealth";
import { useRuntimeSettings } from "@/composables/useRuntimeSettings";
import type { HealthResponse, RuntimeSettingsResponse } from "@/lib/api";

const props = defineProps<{
	initialHealth?: HealthResponse | null;
	initialRuntimeSettings?: RuntimeSettingsResponse | null;
}>();

const { t } = useI18n();
const { baseUrl, fullBaseUrl, isOverridden, setOverride, clearOverride } =
	useBaseUrl();
const { appName, version } = useHealth(props.initialHealth);
const {
	data: runtimeSettings,
	loading: runtimeLoading,
	error: runtimeError,
} = useRuntimeSettings(props.initialRuntimeSettings);

const customBaseUrl = ref(isOverridden.value ? baseUrl.value : "");
const urlError = ref<string | null>(null);
const confirmationMessage = ref<string | null>(null);

function normalizeHttpUrl(raw: string): string | null {
	const trimmed = raw.trim();
	if (!trimmed) {
		return "";
	}
	try {
		const parsed = new URL(trimmed);
		if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
			return null;
		}
		return trimmed.replace(/\/+$/, "");
	} catch {
		return null;
	}
}

function handleBaseUrlInput() {
	if (urlError.value) {
		urlError.value = null;
	}
	if (confirmationMessage.value) {
		confirmationMessage.value = null;
	}
}

function saveApiSettings() {
	urlError.value = null;
	const normalized = normalizeHttpUrl(customBaseUrl.value);
	if (normalized === null) {
		confirmationMessage.value = null;
		urlError.value = t("settings.browserConnection.invalidUrl");
		return;
	}
	if (normalized === "") {
		customBaseUrl.value = "";
		clearOverride();
		confirmationMessage.value = t(
			"settings.browserConnection.resetConfirmation",
		);
		return;
	}
	customBaseUrl.value = normalized;
	setOverride(normalized);
	confirmationMessage.value = t("settings.browserConnection.savedConfirmation");
}

function resetApiSettings() {
	urlError.value = null;
	customBaseUrl.value = "";
	clearOverride();
	confirmationMessage.value = t("settings.browserConnection.resetConfirmation");
}

const runtimeRows = computed(() => {
	const snapshot = runtimeSettings.value;
	if (!snapshot) {
		return [];
	}
	const cacheValue = snapshot.cache.enabled
		? t("settings.runtime.cacheEnabledWithTtl", {
				ttl: snapshot.cache.ttl_secs,
			})
		: t("settings.runtime.disabled");
	return [
		{
			key: "host",
			label: t("settings.runtime.host"),
			value: snapshot.server.host,
		},
		{
			key: "port",
			label: t("settings.runtime.port"),
			value: String(snapshot.server.port),
		},
		{
			key: "routingStrategy",
			label: t("settings.runtime.routingStrategy"),
			value: snapshot.routing.strategy,
		},
		{
			key: "responseCache",
			label: t("settings.runtime.responseCache"),
			value: cacheValue,
		},
		{
			key: "telemetry",
			label: t("settings.runtime.telemetry"),
			value: snapshot.telemetry.enabled
				? t("settings.runtime.enabled")
				: t("settings.runtime.disabled"),
		},
		{
			key: "rateLimiting",
			label: t("settings.runtime.rateLimiting"),
			value: snapshot.rate_limiting.enabled
				? t("settings.runtime.enabled")
				: t("settings.runtime.disabled"),
		},
		{
			key: "apiKeyAuth",
			label: t("settings.runtime.apiKeyAuth"),
			value: snapshot.auth.api_keys.enabled
				? t("settings.runtime.enabled")
				: t("settings.runtime.disabled"),
		},
	];
});
</script>

<template>
	<div class="mx-auto flex w-full max-w-3xl flex-col gap-6">
		<!-- Page Header -->
		<header class="flex flex-col gap-1">
			<h1 class="text-2xl font-semibold tracking-tight">
				{{ t('settings.title') }}
			</h1>
			<p class="text-sm text-muted-foreground">
				{{ t('settings.description') }}
			</p>
		</header>

		<!-- Card 1: Browser API Connection -->
		<section class="flex flex-col gap-4 rounded-xl border bg-card p-6">
			<h2 class="text-base font-semibold">
				{{ t('settings.browserConnection.title') }}
			</h2>

			<div class="flex flex-col gap-2">
				<label class="text-sm font-medium" for="settings-base-url">
					{{ t('settings.browserConnection.baseUrl') }}
				</label>
				<Input
					id="settings-base-url"
					v-model="customBaseUrl"
					:aria-describedby="urlError ? 'settings-base-url-error' : 'settings-base-url-scope'"
					:aria-invalid="urlError ? 'true' : undefined"
					:placeholder="fullBaseUrl"
					class="font-mono text-sm"
					type="url"
					@input="handleBaseUrlInput"
				/>
				<p
					v-if="urlError"
					id="settings-base-url-error"
					class="text-xs text-destructive"
					role="alert"
				>
					{{ urlError }}
				</p>
			</div>

			<div class="flex flex-wrap items-center justify-between gap-4 pt-1">
				<div class="flex items-center gap-2">
					<Button type="button" @click="saveApiSettings">
						{{ t('common.save') }}
					</Button>
					<Button type="button" variant="outline" @click="resetApiSettings">
						{{ t('settings.browserConnection.reset') }}
					</Button>
				</div>

				<div class="flex flex-wrap items-center gap-3">
					<span id="settings-base-url-scope" class="text-xs text-muted-foreground">
						{{ t('settings.browserConnection.scopeNote') }}
					</span>
					<span
						v-if="confirmationMessage"
						class="inline-flex items-center gap-1.5 rounded-lg border bg-muted/50 px-2.5 py-1 text-xs font-medium text-foreground"
						role="status"
						aria-live="polite"
					>
						<CheckCircle2 class="size-3.5 shrink-0" aria-hidden="true" />
						<span>{{ confirmationMessage }}</span>
					</span>
				</div>
			</div>
		</section>

		<!-- Card 2: Runtime Configuration -->
		<section class="flex flex-col gap-4 rounded-xl border bg-card p-6">
			<h2 class="text-base font-semibold">
				{{ t('settings.runtime.title') }}
			</h2>

			<div
				class="flex items-start gap-2.5 rounded-lg border bg-muted/50 px-3.5 py-2.5 text-xs text-muted-foreground"
			>
				<Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
				<p>{{ t('settings.runtime.notice') }}</p>
			</div>

			<p
				v-if="runtimeLoading"
				aria-live="polite"
				class="py-3 text-sm text-muted-foreground"
				role="status"
			>
				{{ t('settings.runtime.loading') }}
			</p>
			<p
				v-else-if="runtimeError || !runtimeSettings"
				class="py-3 text-sm text-destructive"
				role="alert"
			>
				{{ t('settings.runtime.unavailable') }}
			</p>
			<dl v-else class="divide-y border-t">
				<div
					v-for="row in runtimeRows"
					:key="row.key"
					class="grid grid-cols-1 items-center gap-1 py-3 sm:grid-cols-3 sm:gap-2"
				>
					<dt class="text-sm font-medium text-muted-foreground">
						{{ row.label }}
					</dt>
					<dd class="font-mono text-sm text-foreground sm:col-span-2">
						{{ row.value }}
					</dd>
				</div>
			</dl>
		</section>

		<!-- Card 3: About -->
		<section
			class="flex items-center justify-between gap-4 rounded-xl border bg-card px-6 py-4"
		>
			<div class="flex flex-col gap-0.5">
				<h2 class="text-sm font-semibold">{{ t('settings.about') }}</h2>
				<p class="text-xs text-muted-foreground">
					{{ t('settings.aboutSubtitle') }}
				</p>
			</div>
			<span
				class="rounded-lg border bg-muted/50 px-2.5 py-1 font-mono text-xs text-foreground"
			>
				{{ version ? `${appName} ${version}` : appName }}
			</span>
		</section>
	</div>
</template>

<script lang="ts" setup>
import {AlertCircle, AlertTriangle, CheckCircle2, Loader2, Trash2,} from "@lucide/vue";
import {computed, onUnmounted, ref, watch} from "vue";
import {useI18n} from "vue-i18n";
import PasswordInput from "@/components/PasswordInput.vue";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import {Button} from "@/components/ui/button";
import {
  Dialog,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogScrollContent,
  DialogTitle,
} from "@/components/ui/dialog";
import {Input} from "@/components/ui/input";
import {Label} from "@/components/ui/label";
import {NativeSelect, NativeSelectOption} from "@/components/ui/native-select";
import {Switch} from "@/components/ui/switch";
import {ToggleGroup, ToggleGroupItem} from "@/components/ui/toggle-group";
import {useProviderDescriptors} from "@/composables/useProviderDescriptors";
import {useProviders} from "@/composables/useProviders";
import {
  type AuthType,
  findCatalogEntry,
  PROVIDER_KINDS,
  type ProviderKind,
} from "@/config/providerCatalog";
import {
  type CreateProviderRequest,
  OAUTH_FLOW_TYPES,
  type OAuthFlowType,
  type ProviderConnectionResponse,
  type TestConnectionResponse,
  type UpdateProviderRequest,
  type WireAuthType,
} from "@/lib/api";

type DialogMode = "create" | "edit";

const props = withDefaults(
  defineProps<{
    /** v-model:open — controlled by parent */
    open?: boolean;
    /** When provided, dialog is scoped to this provider (no kind selector) */
    providerKind?: ProviderKind;
    /** When provided, the connection uses this authentication method. */
    authType?: AuthType;
    /** 'create' = new connection, 'edit' = load existing connection */
    mode?: DialogMode;
    /** Required when mode='edit' */
    connectionId?: string;
  }>(),
  {open: false, mode: "create"},
);

const emit = defineEmits<{
  "update:open": [value: boolean];
  saved: [connection: ProviderConnectionResponse];
  deleted: [id: string];
}>();

const {t} = useI18n();
const {
  create,
  update,
  remove,
  testCredentials,
  fetch,
  providerById,
  startOAuthFlow,
  getOAuthStatus
} =
  useProviders();
const {catalog: descriptorCatalog, fetch: fetchDescriptors} = useProviderDescriptors();

// ---------------------------------------------------------------------------
// Form state
// ---------------------------------------------------------------------------

/** Currently selected kind. Defaults to prop or first catalog entry. */
const kind = ref<ProviderKind>(props.providerKind ?? PROVIDER_KINDS[0].kind);
/** Currently selected auth type. OAuth is gated — see supportsOAuth below. */
const selectedAuthType = ref<AuthType>("apikey");

interface FormState {
  displayName: string;
  apiKey: string;
  baseUrl: string;
  priority: number;
  models: string;
  enabled: boolean;
  oauthClientId: string;
  oauthClientSecret: string;
  oauthTenantId: string;
  oauthProjectId: string;
  oauthFlowType: OAuthFlowType;
}

function blankForm(): FormState {
  return {
    displayName: "",
    apiKey: "",
    baseUrl: findCatalogEntry(kind.value).defaultBaseUrl,
    priority: 50,
    models: "",
    enabled: true,
    oauthClientId: "",
    oauthClientSecret: "",
    oauthTenantId: "",
    oauthProjectId: "",
    oauthFlowType: OAUTH_FLOW_TYPES.AUTHORIZATION_CODE,
  };
}

const form = ref<FormState>(blankForm());
const testing = ref(false);
const saving = ref(false);
const deleting = ref(false);
const testResult = ref<TestConnectionResponse | null>(null);
const loadingForm = ref(false);
const showDeleteConfirm = ref(false);
const oauthFlowId = ref<string | null>(null);
const oauthUserCode = ref<string | null>(null);
const oauthVerificationUri = ref<string | null>(null);
const oauthAuthorizationUrl = ref<string | null>(null);
const oauthMessage = ref<string | null>(null);
const oauthBusy = ref(false);
let oauthPollTimer: number | undefined;

// ---------------------------------------------------------------------------
// Derived state
// ---------------------------------------------------------------------------

const isEditMode = computed(() => props.mode === "edit");
const showKindSelector = computed(() => props.providerKind === undefined);
const catalogEntry = computed(() => findCatalogEntry(kind.value));
const authTypes = computed(() => descriptorCatalog.value.find((entry) => entry.kind === kind.value)?.authTypes ?? catalogEntry.value.authTypes);
const showAuthTypeSelector = computed(
  () =>
    props.authType === undefined &&
    kind.value !== "azure-openai" &&
    (authTypes.value.length > 1 ||
      (isEditMode.value && !authTypes.value.includes(selectedAuthType.value))),
);

function defaultAuthType(): AuthType {
  if (props.authType && authTypes.value.includes(props.authType)) {
    return props.authType;
  }
  return authTypes.value.includes("apikey")
    ? "apikey"
    : (authTypes.value[0] ?? "oauth");
}

function getProviderLabel(entry: (typeof descriptorCatalog.value)[number]) {
  return entry.displayNameKey ? t(entry.displayNameKey) : entry.label;
}

const providerLabel = computed(() => {
  const entry = descriptorCatalog.value.find((item) => item.kind === kind.value);
  return entry
    ? getProviderLabel(entry)
    : catalogEntry.value.displayNameKey
      ? t(catalogEntry.value.displayNameKey)
      : kind.value;
});
const isApikey = computed(() => selectedAuthType.value === "apikey");
const supportsOAuth = computed(() =>
  authTypes.value.includes("oauth"),
);
const isOAuth = computed(() => selectedAuthType.value === "oauth");
const canStartOAuth = computed(
  () =>
    !oauthBusy.value &&
    !saving.value &&
    isOAuth.value &&
    form.value.displayName.trim() !== "" &&
    form.value.oauthClientId.trim() !== "" &&
    (kind.value !== "azure-openai" || form.value.baseUrl.startsWith("https://")) &&
    (kind.value !== "azure-openai" || firstModel() !== null) &&
    (kind.value !== "gemini" ||
      isEditMode.value ||
      form.value.oauthProjectId.trim() !== "") &&
    (kind.value === "azure-openai" ||
      form.value.oauthFlowType !== OAUTH_FLOW_TYPES.DEVICE_CODE),
);
// Managed-cloud providers (e.g. Ollama Cloud) ship with a vendor-fixed
// base URL — we still send it to the backend, but the user has no reason
// to edit it and may shoot themselves in the foot if they do. Default
// to `true` to keep current behavior for every other provider.
const baseUrlEditable = computed(
  () => catalogEntry.value.baseUrlEditable ?? true,
);

const canTest = computed(
  () =>
    !testing.value &&
    !saving.value &&
    form.value.displayName.trim() !== "" &&
    (isApikey.value ? form.value.apiKey.trim() !== "" : false),
);

const canSave = computed(
  () => canTest.value && testResult.value?.valid === true && !saving.value,
);

/**
 * Display message for the test-result block. Derived from the wire
 * response so the user sees a single human-readable line regardless
 * of which variant the backend emitted.
 */
const testResultMessage = computed(() => {
  const r = testResult.value;
  if (!r) return "";
  if (r.warning) return r.warning;
  if (r.error) return r.error;
  if (r.status === "ok") {
    return `Connected successfully (${r.latencyMs ?? 0}ms)`;
  }
  return `Status: ${r.status}`;
});

const isTestResultFailure = computed(() => {
  const r = testResult.value;
  if (!r) return false;
  return r.status !== "ok" && r.status !== "warning" && r.status !== "unknown";
});

// ---------------------------------------------------------------------------
// Wire format helpers
// ---------------------------------------------------------------------------

/** Internal `apikey` → wire `apiKey` (backend enum uses camelCase). */
function wireAuthType(a: AuthType): WireAuthType {
  return a === "apikey" ? "apiKey" : "oauth";
}

function buildTestPayload() {
  const runtimeId = `${kind.value}-test-${Date.now()}-${crypto.randomUUID().slice(0, 8)}`;
  return {
    providerKind: kind.value,
    providerRuntimeId: runtimeId,
    authType: wireAuthType(selectedAuthType.value),
    credentials: isApikey.value ? {apiKey: form.value.apiKey} : {},
    config: {
      maxConcurrent: 10,
      quotaWindowThresholds: {warning: 0.8, error: 0.95},
      defaultModel: firstModel() ?? undefined,
      baseUrl: form.value.baseUrl.trim() || undefined,
    },
  };
}

function firstModel(): string | null {
  const first = form.value.models.split(",")[0]?.trim() ?? "";
  return first === "" ? null : first;
}

function buildCreateRequest(): CreateProviderRequest {
  const runtimeId = `${kind.value}-${Date.now()}-${crypto.randomUUID().slice(0, 8)}`;
  return {
    providerKind: kind.value,
    providerRuntimeId: runtimeId,
    authType: wireAuthType(selectedAuthType.value),
    name: form.value.displayName.trim(),
    priority: form.value.priority,
    isActive: form.value.enabled,
    credentials: isApikey.value
      ? {apiKey: form.value.apiKey}
      : {apiKey: ""},
    config: {
      maxConcurrent: 10,
      quotaWindowThresholds: {warning: 0.8, error: 0.95},
      defaultModel: firstModel() ?? undefined,
      baseUrl: form.value.baseUrl.trim() || undefined,
    },
  };
}

function buildUpdateRequest(
  existing: ProviderConnectionResponse,
): UpdateProviderRequest {
  // API key is only sent when the user typed a new one (stored secrets
  // are never re-exposed on edit, see spec REQ-3 Scenario "Edit existing").
  const credentials =
    isApikey.value && form.value.apiKey.trim() !== ""
      ? {apiKey: form.value.apiKey}
      : undefined;
  return {
    expectedUpdatedAt: existing.updatedAt,
    providerKind: kind.value,
    authType: wireAuthType(selectedAuthType.value),
    name: form.value.displayName.trim(),
    priority: form.value.priority,
    isActive: form.value.enabled,
    credentials,
    config: {
      maxConcurrent: 10,
      quotaWindowThresholds: {warning: 0.8, error: 0.95},
      defaultModel: firstModel() ?? undefined,
      baseUrl: form.value.baseUrl.trim() || undefined,
    },
  };
}

// ---------------------------------------------------------------------------
// Lifecycle: load on open, reset on close
// ---------------------------------------------------------------------------

function loadFromConnection(conn: ProviderConnectionResponse) {
  kind.value = conn.providerKind;
  selectedAuthType.value = conn.authType === "oauth" ? "oauth" : "apikey";
  form.value.displayName = conn.name;
  form.value.baseUrl =
    conn.config.baseUrl ?? findCatalogEntry(kind.value).defaultBaseUrl;
  form.value.priority = conn.priority;
  form.value.models = conn.config.defaultModel ?? "";
  form.value.enabled = conn.isActive;
  form.value.apiKey = ""; // never re-expose stored secret
  form.value.oauthClientId = conn.oauthClientId ?? "";
  form.value.oauthTenantId = conn.oauthTenantId ?? "";
  form.value.oauthProjectId = ""; // project IDs are kept out of connection DTOs
  testResult.value = null;
}

function resetForm() {
  stopOAuthPolling();
  loadingForm.value = false;
  oauthFlowId.value = null;
  oauthUserCode.value = null;
  oauthVerificationUri.value = null;
  oauthAuthorizationUrl.value = null;
  oauthMessage.value = null;
  oauthBusy.value = false;
  kind.value = props.providerKind ?? PROVIDER_KINDS[0].kind;
  selectedAuthType.value = defaultAuthType();
  form.value = blankForm();
  testResult.value = null;
  showDeleteConfirm.value = false;
}

watch(
  () => props.open,
  async (isOpen, _previous, onCleanup) => {
    let active = true;
    onCleanup(() => {
      active = false;
    });
    if (!isOpen) {
      resetForm();
      return;
    }
    loadingForm.value = true;
    try {
      let connection: ProviderConnectionResponse | undefined;
      if (isEditMode.value && props.connectionId) {
        connection = providerById.value.get(props.connectionId);
        if (!connection) {
          await fetch();
          if (!active || !props.open) return;
          connection = providerById.value.get(props.connectionId);
        }
      } else {
        if (props.providerKind) kind.value = props.providerKind;
        selectedAuthType.value = defaultAuthType();
        form.value = blankForm();
        testResult.value = null;
      }

      await fetchDescriptors();
      if (!active || !props.open) return;
      if (
        !props.providerKind &&
        descriptorCatalog.value.length &&
        !descriptorCatalog.value.some((item) => item.kind === kind.value)
      ) {
        kind.value = descriptorCatalog.value[0].kind;
      }
      if (!isEditMode.value) selectedAuthType.value = defaultAuthType();
      if (isEditMode.value && connection) loadFromConnection(connection);
    } finally {
      if (active) loadingForm.value = false;
    }
  },
  {immediate: true},
);

// When the user changes the kind manually (create mode), keep baseUrl in sync
// with the catalog default so the user always starts from a known-good URL.
watch(kind, (newKind) => {
  if (!isEditMode.value) {
    form.value.baseUrl = findCatalogEntry(newKind).defaultBaseUrl;
    if (
      newKind === "azure-openai" ||
      !authTypes.value.includes(selectedAuthType.value)
    ) {
      selectedAuthType.value = defaultAuthType();
    }
  }
});

watch(
  () => props.authType,
  (newAuthType) => {
    if (
      newAuthType &&
      !isEditMode.value &&
      authTypes.value.includes(newAuthType)
    ) {
      selectedAuthType.value = newAuthType;
      testResult.value = null;
    }
  },
);

// ---------------------------------------------------------------------------
// Event handlers
// ---------------------------------------------------------------------------

function handleOpenChange(value: boolean) {
  emit("update:open", value);
}

async function handleTest() {
  if (!canTest.value) return;
  testing.value = true;
  testResult.value = null;
  try {
    const result = await testCredentials(buildTestPayload());
    if (result) {
      testResult.value = result;
    } else {
      testResult.value = {
        valid: false,
        status: "unhealthy",
        latencyMs: null,
        error: "Connection failed",
        warning: null,
        method: null,
      };
    }
  } catch (e) {
    testResult.value = {
      valid: false,
      status: "unhealthy",
      latencyMs: null,
      error: e instanceof Error ? e.message : "Test failed",
      warning: null,
      method: null,
    };
  } finally {
    testing.value = false;
  }
}

function stopOAuthPolling() {
  if (oauthPollTimer !== undefined) {
    globalThis.clearInterval(oauthPollTimer);
    oauthPollTimer = undefined;
  }
}

async function handleOAuthConnect() {
  if (!canStartOAuth.value) return;
  oauthBusy.value = true;
  oauthMessage.value = t("providers.oauth.starting");
  const authWindow =
    form.value.oauthFlowType === OAUTH_FLOW_TYPES.AUTHORIZATION_CODE
      ? globalThis.open("about:blank", "_blank")
      : null;
  const existing =
    isEditMode.value && props.connectionId
      ? providerById.value.get(props.connectionId)
      : undefined;
  const runtimeId =
    existing?.providerRuntimeId ??
    `${kind.value}-${Date.now()}-${crypto.randomUUID().slice(0, 8)}`;
  const redirectUri = new URL(
    "/api/oauth/callback",
    globalThis.location.origin,
  ).toString();
  const started = await startOAuthFlow(kind.value, {
    flowType: form.value.oauthFlowType,
    connectionId: existing?.id,
    providerRuntimeId: runtimeId,
    name: form.value.displayName.trim(),
    priority: form.value.priority,
    isActive: form.value.enabled,
    config: {
      maxConcurrent: 10,
      quotaWindowThresholds: {warning: 0.8, error: 0.95},
      defaultModel: firstModel() ?? undefined,
      baseUrl: form.value.baseUrl.trim() || undefined,
    },
    clientId: form.value.oauthClientId.trim(),
    clientSecret: form.value.oauthClientSecret.trim() || undefined,
    tenantId: form.value.oauthTenantId.trim() || undefined,
    redirectUri,
    projectId: form.value.oauthProjectId.trim() || undefined,
  });
  if (!started) {
    authWindow?.close();
    oauthBusy.value = false;
    oauthMessage.value = t("providers.oauth.startFailed");
    return;
  }

  oauthFlowId.value = started.flowId;
  oauthUserCode.value = started.userCode;
  oauthVerificationUri.value = started.verificationUri;
  oauthAuthorizationUrl.value = started.authorizationUrl;
  oauthMessage.value = started.message ?? t("providers.oauth.waiting");
  if (started.authorizationUrl) {
    if (authWindow) {
      authWindow.opener = null;
      authWindow.location.href = started.authorizationUrl;
    } else {
      oauthMessage.value = t("providers.oauth.openAuthorizationLink");
    }
  }
  oauthPollTimer = globalThis.setInterval(
    () => void pollOAuthStatus(),
    Math.max((started.intervalSecs ?? 2) * 1000, 2000),
  );
  await pollOAuthStatus();
}

async function pollOAuthStatus() {
  if (!oauthFlowId.value) return;
  const status = await getOAuthStatus(kind.value, {flowId: oauthFlowId.value});
  if (!status) return;
  oauthMessage.value = status.message ?? t("providers.oauth.waiting");
  if (status.status === "connected" && status.connectionId) {
    stopOAuthPolling();
    await fetch();
    const connection = providerById.value.get(status.connectionId);
    if (connection) {
      emit("saved", connection);
      emit("update:open", false);
    } else {
      oauthMessage.value = t("providers.oauth.connectionNotFound");
    }
    oauthBusy.value = false;
  } else if (status.status === "failed" || status.status === "expired") {
    stopOAuthPolling();
    oauthBusy.value = false;
  }
}

async function handleSave() {
  if (!canSave.value) return;
  saving.value = true;
  try {
    if (isEditMode.value && props.connectionId) {
      const existing = providerById.value.get(props.connectionId);
      if (!existing) {
        testResult.value = {
          valid: false,
          status: "unhealthy",
          latencyMs: null,
          error: "Connection not found",
          warning: null,
          method: null,
        };
        return;
      }
      const updated = await update(
        props.connectionId,
        buildUpdateRequest(existing),
      );
      if (updated) {
        emit("saved", updated);
        emit("update:open", false);
      }
    } else {
      const created = await create(buildCreateRequest());
      if (created) {
        await fetch();
        emit("saved", created);
        emit("update:open", false);
      }
    }
  } finally {
    saving.value = false;
  }
}

async function handleDelete() {
  if (!isEditMode.value || !props.connectionId) return;
  deleting.value = true;
  try {
    const ok = await remove(props.connectionId);
    if (ok) {
      emit("deleted", props.connectionId);
      showDeleteConfirm.value = false;
      emit("update:open", false);
    }
  } finally {
    deleting.value = false;
  }
}

onUnmounted(stopOAuthPolling);
</script>

<template>
  <Dialog :open="open" @update:open="handleOpenChange">
    <DialogScrollContent class="sm:max-w-140">
      <DialogHeader>
        <DialogTitle>
          {{
            isEditMode
              ? t('providers.form.editTitle', {
                providerName: providerLabel || t(catalogEntry.displayNameKey),
              })
              : t('providers.form.createTitle', {
                providerName: providerLabel || t(catalogEntry.displayNameKey),
              })
          }}
        </DialogTitle>
        <DialogDescription v-if="showAuthTypeSelector">
          {{ t('providers.form.authType') }}
        </DialogDescription>
      </DialogHeader>

      <p
        v-if="loadingForm"
        class="py-2 text-sm text-muted-foreground"
        data-testid="provider-form-loading"
        role="status"
      >
        {{ t('common.loading') }}
      </p>
      <div
        :aria-busy="loadingForm"
        :inert="loadingForm ? 'true' : undefined"
        class="space-y-4 py-2"
        data-testid="provider-form"
      >
        <!-- Kind selector (hidden when providerKind is pre-scoped) -->
        <div v-if="showKindSelector" class="space-y-2">
          <Label for="kind">
            {{ t('providers.form.selectProvider') }}
          </Label>
          <NativeSelect
            id="kind"
            v-model="kind"
            :aria-label="t('providers.form.selectProvider')"
            data-testid="kind-select-trigger"
          >
            <NativeSelectOption
              v-for="entry in descriptorCatalog"
              :key="entry.kind"
              :value="entry.kind"
            >
              {{ getProviderLabel(entry) }}
            </NativeSelectOption>
          </NativeSelect>
        </div>

        <!-- Auth type toggle (shown for multiple methods or an unsupported saved method) -->
        <div v-if="showAuthTypeSelector" class="space-y-2">
          <span id="provider-auth-type-label" class="text-sm font-medium">
            {{ t('providers.form.authType') }}
          </span>
          <ToggleGroup
            v-model="selectedAuthType"
            aria-labelledby="provider-auth-type-label"
            class="justify-start"
            data-testid="auth-type-toggle"
            type="single"
          >
            <ToggleGroupItem
              :aria-label="t('providers.form.authTypeApikey')"
              :disabled="!authTypes.includes('apikey')"
              data-testid="auth-type-apikey"
              value="apikey"
            >
              {{ t('providers.form.authTypeApikey') }}
            </ToggleGroupItem>
            <ToggleGroupItem
              :aria-label="t('providers.form.authTypeOauth')"
              :disabled="!supportsOAuth"
              data-testid="auth-type-oauth"
              value="oauth"
            >
              {{ t('providers.form.authTypeOauth') }}
            </ToggleGroupItem>
          </ToggleGroup>
          <p
            v-if="!supportsOAuth"
            class="text-xs text-muted-foreground"
            data-testid="oauth-coming-soon"
          >
            {{ t('providers.form.oauthComingSoon') }}
          </p>
        </div>

        <!-- Display name -->
        <div class="space-y-2">
          <Label for="displayName">{{ t('providers.form.displayName') }}</Label>
          <Input
            id="displayName"
            v-model="form.displayName"
            :disabled="saving"
            :placeholder="
              t('providers.form.displayNamePlaceholder', {
                providerName: providerLabel || t(catalogEntry.displayNameKey),
              })
            "
            data-testid="input-displayName"
          />
        </div>

        <!-- API key (apikey auth only) -->
        <div v-if="isApikey" class="space-y-2">
          <Label for="apiKey">{{ t('providers.form.apiKey') }}</Label>
          <PasswordInput
            id="apiKey"
            v-model="form.apiKey"
            :disabled="saving"
            :placeholder="t('providers.form.apiKeyPlaceholder')"
          />
        </div>

        <div v-if="isOAuth" class="space-y-4 rounded-md border p-3">
          <div class="space-y-2">
            <Label for="oauthClientId">{{ t('providers.oauth.clientId') }}</Label>
            <Input
              id="oauthClientId"
              v-model="form.oauthClientId"
              :disabled="oauthBusy"
              autocapitalize="off"
              autocomplete="off"
              data-testid="oauth-client-id"
              spellcheck="false"
            />
          </div>
          <div class="space-y-2">
            <Label for="oauthClientSecret">{{ t('providers.oauth.clientSecret') }}</Label>
            <PasswordInput
              id="oauthClientSecret"
              v-model="form.oauthClientSecret"
              :disabled="oauthBusy"
              data-testid="oauth-client-secret"
            />
          </div>
          <div v-if="kind === 'azure-openai'" class="space-y-2">
            <Label for="oauthTenantId">{{ t('providers.oauth.tenantId') }}</Label>
            <Input
              id="oauthTenantId"
              v-model="form.oauthTenantId"
              :disabled="oauthBusy"
              autocapitalize="off"
              autocomplete="off"
              data-testid="oauth-tenant-id"
              spellcheck="false"
            />
            <Label for="oauthFlowType">
              {{ t('providers.oauth.flowType') }}
            </Label>
            <NativeSelect
              id="oauthFlowType"
              v-model="form.oauthFlowType"
              :aria-label="t('providers.oauth.flowType')"
              :disabled="oauthBusy"
            >
              <NativeSelectOption :value="OAUTH_FLOW_TYPES.AUTHORIZATION_CODE">
                {{ t('providers.oauth.authorizationCode') }}
              </NativeSelectOption>
              <NativeSelectOption :value="OAUTH_FLOW_TYPES.DEVICE_CODE">
                {{ t('providers.oauth.deviceCode') }}
              </NativeSelectOption>
            </NativeSelect>
          </div>
          <div v-if="kind === 'gemini'" class="space-y-2">
            <Label for="oauthProjectId">{{ t('providers.oauth.googleProjectId') }}</Label>
            <Input
              id="oauthProjectId"
              v-model="form.oauthProjectId"
              :disabled="oauthBusy"
              autocapitalize="off"
              autocomplete="off"
              data-testid="oauth-project-id"
              required
              spellcheck="false"
            />
          </div>
          <output v-if="oauthMessage" aria-live="polite" class="space-y-2">
            <p class="text-sm">{{ oauthMessage }}</p>
            <p v-if="oauthUserCode" class="font-mono text-lg font-semibold">
              {{ oauthUserCode }}
            </p>
            <a
              v-if="oauthVerificationUri"
              :href="oauthVerificationUri"
              class="text-sm underline underline-offset-4"
              rel="noopener noreferrer"
              target="_blank"
            >
              {{ t('providers.oauth.openVerificationPage') }}
            </a>
            <a
              v-if="oauthAuthorizationUrl && !oauthUserCode"
              :href="oauthAuthorizationUrl"
              class="text-sm underline underline-offset-4"
              rel="noopener noreferrer"
              target="_blank"
            >
              {{ t('providers.oauth.openAuthorizationPage') }}
            </a>
          </output>
        </div>

        <!-- Base URL (hidden for managed-cloud providers where the
             endpoint is vendor-fixed, e.g. Ollama Cloud) -->
        <div v-if="baseUrlEditable" class="space-y-2">
          <Label for="baseUrl">{{ t('providers.form.baseUrl') }}</Label>
          <Input
            id="baseUrl"
            v-model="form.baseUrl"
            :disabled="saving"
            data-testid="input-baseUrl"
          />
          <p class="text-xs text-muted-foreground">
            {{ t('providers.form.baseUrlHelp') }}
          </p>
        </div>

        <!-- Priority -->
        <div class="space-y-2">
          <Label for="priority">{{ t('providers.form.priority') }}</Label>
          <Input
            id="priority"
            v-model.number="form.priority"
            :disabled="saving"
            data-testid="input-priority"
            max="100"
            min="0"
            type="number"
          />
          <p class="text-xs text-muted-foreground">
            {{ t('providers.form.priorityHelp') }}
          </p>
        </div>

        <!-- Models (comma-separated) -->
        <div class="space-y-2">
          <Label for="models">{{ t('providers.form.models') }}</Label>
          <Input
            id="models"
            v-model="form.models"
            :disabled="saving"
            :placeholder="
              kind === 'azure-openai'
                ? t('providers.oauth.azureDeploymentPlaceholder')
                : t('providers.form.modelsPlaceholder')
            "
            data-testid="input-models"
          />
          <p class="text-xs text-muted-foreground">
            {{
              kind === 'azure-openai'
                ? t('providers.oauth.azureDeploymentHelp')
                : t('providers.form.modelsHelp')
            }}
          </p>
        </div>

        <!-- Enabled -->
        <div class="flex items-center justify-between rounded-md border px-3 py-2">
          <Label for="enabled">{{ t('providers.form.enabled') }}</Label>
          <Switch
            id="enabled"
            v-model="form.enabled"
            :disabled="saving"
            data-testid="switch-enabled"
          />
        </div>

        <!-- Test result -->
        <div
          :aria-live="isTestResultFailure ? 'assertive' : 'polite'"
          :role="isTestResultFailure ? 'alert' : 'status'"
          aria-atomic="true"
          data-testid="test-result-live-region"
        >
          <div
            v-if="testResult"
            class="flex items-start gap-2 rounded-md border p-3"
            data-testid="test-result"
          >
            <CheckCircle2
              v-if="testResult.valid && testResult.status === 'ok'"
              aria-hidden="true"
              class="h-5 w-5 text-green-500 mt-0.5"
              data-testid="test-result-icon-ok"
            />
            <AlertTriangle
              v-else-if="testResult.valid && testResult.status === 'warning'"
              aria-hidden="true"
              class="h-5 w-5 text-yellow-600 mt-0.5"
              data-testid="test-result-icon-warning"
            />
            <AlertCircle
              v-else-if="testResult.status === 'unknown'"
              aria-hidden="true"
              class="h-5 w-5 text-muted-foreground mt-0.5"
              data-testid="test-result-icon-unknown"
            />
            <AlertCircle
              v-else
              aria-hidden="true"
              class="h-5 w-5 text-destructive mt-0.5"
              data-testid="test-result-icon-error"
            />
            <div class="flex-1">
              <p
                :class="
                  testResult.status === 'ok'
                    ? 'text-green-600'
                    : testResult.status === 'warning'
                      ? 'text-yellow-600'
                      : testResult.status === 'unknown'
                        ? 'text-muted-foreground'
                        : 'text-destructive'
                "
                class="text-sm font-medium"
                data-testid="test-result-status"
              >
                {{
                  testResult.status === 'ok'
                    ? t('providers.form.testSuccess')
                    : testResult.status === 'warning'
                      ? t('providers.form.testWarning')
                      : testResult.status === 'unknown'
                        ? t('providers.form.testUnknown')
                        : t('providers.form.testFailed')
                }}
              </p>
              <p class="text-xs text-muted-foreground mt-0.5" data-testid="test-result-message">
                {{ testResultMessage }}
              </p>
            </div>
          </div>
        </div>
      </div>

      <DialogFooter class="flex-col sm:flex-row gap-2">
        <div class="flex gap-2">
          <Button
            v-if="!isOAuth"
            :disabled="!canTest || loadingForm"
            data-testid="test-button"
            variant="outline"
            @click="handleTest"
          >
            <Loader2 v-if="testing" class="h-4 w-4 mr-2 animate-spin"/>
            {{
              testing
                ? t('providers.form.testing')
                : t('providers.form.testCredentials')
            }}
          </Button>
          <Button
            v-if="!isOAuth"
            :disabled="!canSave || loadingForm"
            data-testid="save-button"
            @click="handleSave"
          >
            <Loader2 v-if="saving" class="h-4 w-4 mr-2 animate-spin"/>
            {{ t('providers.form.save') }}
          </Button>
          <Button
            v-if="isOAuth"
            :disabled="loadingForm || !canStartOAuth || oauthBusy"
            data-testid="oauth-connect-button"
            @click="handleOAuthConnect"
          >
            <Loader2 v-if="oauthBusy" class="h-4 w-4 mr-2 animate-spin"/>
            {{ oauthBusy ? t('providers.oauth.waiting') : t('providers.oauth.connect') }}
          </Button>
        </div>
        <Button
          v-if="isEditMode"
          class="sm:ml-auto"
          data-testid="delete-button"
          :disabled="loadingForm"
          variant="destructive"
          @click="showDeleteConfirm = true"
        >
          <Trash2 class="h-4 w-4 mr-2"/>
          {{ t('providers.form.delete') }}
        </Button>
      </DialogFooter>
    </DialogScrollContent>

    <!-- Delete confirmation -->
    <AlertDialog :open="showDeleteConfirm" @update:open="(v: boolean) => (showDeleteConfirm = v)">
      <AlertDialogContent data-testid="delete-confirm">
        <AlertDialogHeader>
          <AlertDialogTitle>
            {{ t('providers.details.deleteConfirm') }}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {{ form.displayName || providerLabel || t(catalogEntry.displayNameKey) }}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel data-testid="delete-cancel">
            {{ t('providers.form.cancel') }}
          </AlertDialogCancel>
          <AlertDialogAction
            data-testid="delete-confirm-button"
            @click="handleDelete"
          >
            <Loader2 v-if="deleting" class="h-4 w-4 mr-2 animate-spin"/>
            {{ t('providers.form.delete') }}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  </Dialog>
</template>

<script lang="ts" setup>
import {useForm} from "@inertiajs/vue3";
import {Lock, ShieldCheck} from "@lucide/vue";
import {computed, nextTick, ref} from "vue";
import {useI18n} from "vue-i18n";
import {useRouter} from "vue-router";
import PageHeader from "@/components/PageHeader.vue";
import PasswordInput from "@/components/PasswordInput.vue";
import {Button} from "@/components/ui/button";
import {Input} from "@/components/ui/input";
import {Label} from "@/components/ui/label";
import {getInertiaCsrfToken} from "@/lib/inertiaCsrf";
import {useAuthStore} from "@/stores/auth";

const props = defineProps({
  bootstrapRequired: {type: Boolean, default: null},
  inertiaPage: {type: Boolean, default: false},
});
const {t} = useI18n();
const router = props.inertiaPage ? null : useRouter();
const auth = useAuthStore();
const loginForm = props.inertiaPage
  ? useForm({username: "admin", password: ""})
  : null;
const setupForm = props.inertiaPage
  ? useForm({setup_token: "", password: ""})
  : null;
const csrfPending = ref(false);
const bootstrapRequired = computed(
  () => props.bootstrapRequired ?? auth.bootstrapRequired,
);
const isLoading = computed(
  () => csrfPending.value || loginForm?.processing || setupForm?.processing || auth.isLoading,
);

// ── setup form ─────────────────────────────────────────────────────────────────
const setupToken = ref("");
const setupPassword = ref("");
const setupConfirm = ref("");
const setupError = ref<string | null>(null);
const localSetupErrorTarget = ref<"setup_token" | "password" | null>(null);
const setupErrorTarget = computed(
  () =>
    (setupForm?.errors.setup_token && "setup_token") ||
    (setupForm?.errors.password && "password") ||
    localSetupErrorTarget.value,
);
const setupErrorMessage = computed(() => {
  const errorCode = setupForm?.errors.setup_token ?? setupForm?.errors.password;
  if (!errorCode) return setupError.value;
  if (errorCode === "invalid_setup_token") return t("setup.error.invalidToken");
  if (errorCode === "weak_password") return t("setup.error.weakPassword");
  if (errorCode === "already_initialized") {
    return t("setup.error.alreadyInitialized");
  }
  return t("setup.error.unknown");
});

async function focusField(id: string) {
  await nextTick();
  document.getElementById(id)?.focus();
}

async function getCsrfHeaders(forceRefresh = false) {
  csrfPending.value = true;
  try {
    return {"X-CSRF-Token": await getInertiaCsrfToken(forceRefresh)};
  } finally {
    csrfPending.value = false;
  }
}

function clearSetupError(field: "setup_token" | "password" | "confirm") {
  if (field === "setup_token") setupForm?.clearErrors("setup_token");
  if (field === "password") setupForm?.clearErrors("password");
  if (localSetupErrorTarget.value === field) {
    localSetupErrorTarget.value = null;
    setupError.value = null;
  }
}

const setupPasswordsMatch = computed(
  () => setupPassword.value === setupConfirm.value || setupConfirm.value === "",
);

async function submitSetup() {
  setupError.value = null;
  localSetupErrorTarget.value = null;

  if (setupPassword.value !== setupConfirm.value) {
    focusField("setup-confirm");
    return;
  }

  if (setupPassword.value.length < 12) {
    setupError.value = t("setup.error.passwordTooShort");
    localSetupErrorTarget.value = "password";
    focusField("setup-password");
    return;
  }

  if (setupForm && loginForm) {
    setupForm.setup_token = setupToken.value.trim();
    setupForm.password = setupPassword.value;
    try {
      const headers = await getCsrfHeaders();
      setupForm.post("/api/bootstrap/setup", {
        headers,
        preserveScroll: true,
        onError: (errors) => {
          const errorCode = errors.setup_token ?? errors.password;
          setupError.value = errorCode ? null : t("setup.error.unknown");
          localSetupErrorTarget.value = errors.password ? "password" : "setup_token";
          focusField(errors.password ? "setup-password" : "setup-token");
        },
        onSuccess: async () => {
          loginForm.password = setupPassword.value;
          try {
            const loginHeaders = await getCsrfHeaders(true);
            loginForm.post("/login", {
              headers: loginHeaders,
              preserveScroll: true,
              onError: (errors) => {
                loginError.value = errors.password
                  ? t("auth.error.invalidCredentials")
                  : t("auth.error.unknown");
                focusField("login-password");
              },
            });
          } catch {
            loginError.value = t("auth.error.unknown");
            focusField("login-password");
          }
        },
      });
    } catch {
      setupError.value = t("setup.error.unknown");
      localSetupErrorTarget.value = "setup_token";
      focusField("setup-token");
    }
    return;
  }

  try {
    await auth.setupAdminPassword(setupToken.value, setupPassword.value);
    await router?.push({name: "Home"});
  } catch {
    setupError.value = auth.error ?? t("setup.error.unknown");
  }
}

// ── login form ────────────────────────────────────────────────────────────────
const loginPassword = ref("");
const loginError = ref<string | null>(null);
const loginErrorMessage = computed(() => {
  const errorCode = loginForm?.errors.password;
  if (errorCode === "invalid_credentials") {
    return t("auth.error.invalidCredentials");
  }
  if (setupForm?.errors.setup_token === "already_initialized") {
    return t("setup.error.alreadyInitialized");
  }
  if (errorCode) return t("auth.error.unknown");
  return loginError.value;
});

async function submitLogin() {
  loginError.value = null;

  if (loginForm) {
    loginForm.password = loginPassword.value;
    try {
      const headers = await getCsrfHeaders();
      loginForm.post("/login", {
        headers,
        preserveScroll: true,
        onError: (errors) => {
          loginError.value = errors.password
            ? t("auth.error.invalidCredentials")
            : t("auth.error.unknown");
          focusField("login-password");
        },
      });
    } catch {
      loginError.value = t("auth.error.unknown");
      focusField("login-password");
    }
    return;
  }

  try {
    await auth.login(loginPassword.value);
    await router?.push({name: "Home"});
  } catch {
    loginError.value = auth.error ?? t("auth.error.unknown");
  }
}

function clearLoginError() {
  loginForm?.clearErrors("password");
  loginError.value = null;
}
</script>

<template>
  <main id="main-content" tabindex="-1" class="min-h-screen bg-background flex items-center justify-center p-4 focus:outline-none">
    <div class="w-full max-w-sm space-y-6">

      <!-- ── Setup mode ─────────────────────────────────────────────────── -->
      <template v-if="bootstrapRequired">
        <div class="space-y-2 text-center">
          <div class="flex justify-center mb-2">
            <img alt="Rook" class="block h-14 w-auto dark:hidden"
                 src="/rook-lockup-horizontal.svg"/>
            <img alt="Rook" class="hidden h-14 w-auto dark:block"
                 src="/rook-lockup-horizontal-dark.svg"/>
          </div>
          <div class="flex justify-center">
            <ShieldCheck class="h-8 w-8 text-primary"/>
          </div>
          <PageHeader
            :description="t('setup.description')"
            :title="t('setup.title')"
          />
        </div>

        <form action="/api/bootstrap/setup" class="space-y-4" method="post" @submit.prevent="submitSetup">
          <!-- Setup token -->
          <div class="space-y-2">
            <Label for="setup-token">{{ t('setup.field.token') }}</Label>
            <Input
              id="setup-token"
              name="setup_token"
              v-model="setupToken"
              :aria-describedby="setupErrorTarget === 'setup_token' ? 'setup-error' : undefined"
              :aria-invalid="setupErrorTarget === 'setup_token' ? 'true' : undefined"
              autocomplete="off"
              required
              spellcheck="false"
              type="text"
              @update:model-value="clearSetupError('setup_token')"
            />
          </div>

          <div class="space-y-2">
            <Label for="setup-password">{{ t('setup.field.password') }}</Label>
            <PasswordInput
              id="setup-password"
              name="password"
              v-model="setupPassword"
              :aria-describedby="setupErrorTarget === 'password' ? 'setup-error' : undefined"
              :aria-invalid="setupErrorTarget === 'password' ? true : undefined"
              :error="!setupPasswordsMatch && setupConfirm !== ''"
              :required="true"
              type="new-password"
              @update:model-value="clearSetupError('password')"
            />
          </div>

          <div class="space-y-2">
            <Label for="setup-confirm">{{ t('setup.field.confirm') }}</Label>
            <PasswordInput
              id="setup-confirm"
              name="password_confirmation"
              v-model="setupConfirm"
              :aria-describedby="!setupPasswordsMatch && setupConfirm !== '' ? 'setup-confirm-error' : undefined"
              :aria-invalid="!setupPasswordsMatch && setupConfirm !== '' ? true : undefined"
              :error="!setupPasswordsMatch"
              :required="true"
              type="new-password"
              @update:model-value="clearSetupError('confirm')"
            />
            <p v-if="!setupPasswordsMatch && setupConfirm !== ''" id="setup-confirm-error" class="text-xs text-destructive" role="alert">
              {{ t('setup.error.passwordMismatch') }}
            </p>
          </div>

          <p v-if="setupErrorMessage" id="setup-error" class="text-sm text-destructive text-center" role="alert">
            {{ setupErrorMessage }}
          </p>

          <Button :disabled="isLoading" class="w-full" type="submit">
            <Lock class="mr-2 h-4 w-4"/>
            {{ isLoading ? t('setup.submitting') : t('setup.submit') }}
          </Button>
        </form>
      </template>

      <!-- ── Login mode ────────────────────────────────────────────────── -->
      <template v-else>
        <div class="space-y-2 text-center">
          <div class="flex justify-center mb-2">
            <img alt="Rook" class="block h-14 w-auto dark:hidden"
                 src="/rook-lockup-horizontal.svg"/>
            <img alt="Rook" class="hidden h-14 w-auto dark:block"
                 src="/rook-lockup-horizontal-dark.svg"/>
          </div>
          <div class="flex justify-center">
            <Lock class="h-8 w-8 text-primary"/>
          </div>
          <PageHeader
            :description="t('auth.description')"
            :title="t('auth.title')"
          />
        </div>

        <form action="/login" class="space-y-4" method="post" @submit.prevent="submitLogin">
          <div class="space-y-2">
            <Label for="login-password">{{ t('auth.field.password') }}</Label>
            <PasswordInput
              id="login-password"
              name="password"
              v-model="loginPassword"
              :aria-describedby="loginErrorMessage ? 'login-error' : undefined"
              :aria-invalid="loginErrorMessage ? true : undefined"
              :error="Boolean(loginErrorMessage)"
              :required="true"
              type="current-password"
              @update:model-value="clearLoginError"
            />
          </div>

          <p v-if="loginErrorMessage" id="login-error" class="text-sm text-destructive text-center" role="alert">
            {{ loginErrorMessage }}
          </p>

          <Button :disabled="isLoading" class="w-full" type="submit">
            {{ isLoading ? t('auth.submitting') : t('auth.submit') }}
          </Button>
        </form>
      </template>

    </div>
  </main>
</template>

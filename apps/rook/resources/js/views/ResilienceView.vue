<script lang="ts" setup>
import {onMounted} from "vue";
import {useI18n} from "vue-i18n";
import AsyncViewState from "@/components/AsyncViewState.vue";
import PageHeader from "@/components/PageHeader.vue";
import {Button} from "@/components/ui/button";
import {useResilience} from "@/composables/useResilience";

const {t} = useI18n();
const {states, loading, error, fetch, reset} = useResilience();

async function resetCircuit(provider: string) {
  if (globalThis.confirm(t("resilience.resetConfirm", {provider}))) await reset(provider);
}

onMounted(() => void fetch());
</script>
<template>
  <div class="space-y-6">
    <PageHeader :description="t('resilience.description')" :title="t('resilience.title')"/>
    <AsyncViewState
      :empty="states.length === 0"
      :empty-title="t('resilience.empty')"
      :error="error"
      :loading="loading"
      :on-retry="fetch"
    >
      <div class="overflow-x-auto rounded-lg border">
        <table class="w-full text-sm">
          <thead>
          <tr class="border-b text-left">
            <th scope="col" class="p-3">{{ t("resilience.provider") }}</th>
            <th scope="col" class="p-3">{{ t("resilience.state") }}</th>
            <th scope="col" class="p-3">{{ t("resilience.failures") }}</th>
            <th scope="col" class="p-3">{{ t("resilience.lastFailure") }}</th>
            <th scope="col" class="p-3">{{ t("resilience.cooldown") }}</th>
            <th scope="col" class="p-3">{{ t("resilience.rateLimitReset") }}</th>
            <th scope="col" class="p-3"><span class="sr-only">{{ t("common.actions") }}</span></th>
          </tr>
          </thead>
          <tbody>
          <tr v-for="circuit in states" :key="circuit.provider" class="border-b">
            <td class="p-3">{{ circuit.provider }}</td>
            <td class="p-3"><span
              :class="circuit.state === 'open' ? 'bg-destructive/10 text-destructive' : 'bg-green-500/10 text-green-700'"
              class="rounded px-2 py-1">{{
                circuit.state
              }}</span></td>
            <td class="p-3">{{ circuit.failures }}</td>
            <td class="p-3">
              {{ circuit.last_failure ? new Date(circuit.last_failure).toLocaleString() : "—" }}
            </td>
            <td class="p-3">
              {{ circuit.cooldown_until ? new Date(circuit.cooldown_until).toLocaleString() : "—" }}
            </td>
            <td class="p-3">{{
                circuit.rate_limit_reset ? new Date(circuit.rate_limit_reset * 1000).toLocaleString() : "—"
              }}
            </td>
            <td class="p-3">
              <Button :disabled="circuit.state === 'closed'" type="button" variant="outline"
                      @click="resetCircuit(circuit.provider)">{{ t("resilience.reset") }}
              </Button>
            </td>
          </tr>
          </tbody>
        </table>
      </div>
    </AsyncViewState>
  </div>
</template>

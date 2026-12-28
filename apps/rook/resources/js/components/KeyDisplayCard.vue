<script lang="ts" setup>
import {AlertCircle, Play} from "@lucide/vue";
import {computed} from "vue";
import {useI18n} from "vue-i18n";
import {useRouter} from "vue-router";
import CopyButton from "@/components/CopyButton.vue";
import {Alert, AlertDescription} from "@/components/ui/alert";
import {Button} from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import {useBaseUrl} from "@/composables/useBaseUrl";

const props = defineProps<{
  apiKey: string;
  apiKeyId?: string;
  title?: string;
  description?: string;
  warning?: string;
  onDone?: () => void;
}>();

const {t} = useI18n();
const router = useRouter();
const {fullBaseUrl} = useBaseUrl();

const quickstartCommand = computed(
  () =>
    `curl ${fullBaseUrl.value}/chat/completions \\\n  -H "Content-Type: application/json" \\\n  -H "Authorization: Bearer $ROOK_API_KEY" \\\n  -d '{"model":"gpt-4o","messages":[{"role":"user","content":"Hello"}]}'`,
);

function handleTestInPlayground() {
  if (!props.apiKeyId) return;
  props.onDone?.();
  if (router?.push) {
    void router.push({
      name: "Playground",
      query: {apiKeyId: props.apiKeyId},
    });
  } else {
    const params = new URLSearchParams({apiKeyId: props.apiKeyId});
    window.location.assign(`/dashboard/playground?${params.toString()}`);
  }
}
</script>

<template>
  <Card>
    <CardHeader>
      <CardTitle>{{ title || 'API Key Created' }}</CardTitle>
      <CardDescription v-if="description">
        {{ description }}
      </CardDescription>
    </CardHeader>
    <CardContent class="space-y-4">
      <Alert v-if="warning" variant="destructive">
        <AlertCircle class="h-4 w-4"/>
        <AlertDescription>
          {{ warning }}
        </AlertDescription>
      </Alert>
      <div class="flex items-center gap-2 p-3 bg-muted rounded-md font-mono text-sm">
        <code class="flex-1 break-words overflow-x-auto" data-testid="api-key-display">{{
            apiKey
          }}</code>
        <CopyButton :value="apiKey"/>
      </div>

      <div class="space-y-1.5">
        <div class="flex items-center justify-between">
          <span class="text-xs font-medium text-muted-foreground">
            {{ t("endpoints.quickstart.title") }}
          </span>
          <CopyButton :value="quickstartCommand" size="sm"/>
        </div>
        <pre
          class="overflow-x-auto rounded-md border bg-muted/50 p-3 font-mono text-xs leading-relaxed"
          data-testid="api-key-quickstart"
        ><code>{{ quickstartCommand }}</code></pre>
      </div>
    </CardContent>
    <CardFooter v-if="onDone || apiKeyId" class="flex items-center justify-end gap-2">
      <Button
        v-if="apiKeyId"
        data-testid="key-test-in-playground"
        type="button"
        variant="outline"
        @click="handleTestInPlayground"
      >
        <Play class="mr-1.5 h-3.5 w-3.5"/>
        {{ t("apiKeys.testInPlayground") }}
      </Button>
      <Button v-if="onDone" type="button" @click="onDone">Done</Button>
    </CardFooter>
  </Card>
</template>

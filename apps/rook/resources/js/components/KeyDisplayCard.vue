<script lang="ts" setup>
import { AlertCircle, Terminal } from "@lucide/vue";
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import CopyButton from "@/components/CopyButton.vue";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
	Card,
	CardContent,
	CardDescription,
	CardFooter,
	CardHeader,
	CardTitle,
} from "@/components/ui/card";
import { useBaseUrl } from "@/composables/useBaseUrl";
import { useDashboardNavigation } from "@/composables/useDashboardNavigation";
import { buildCurlSnippet } from "@/lib/quickstartSnippets";

const props = defineProps<{
	apiKey: string;
	apiKeyId?: string;
	title?: string;
	description?: string;
	warning?: string;
	warningText?: string;
	onDone?: () => void;
}>();

const { t } = useI18n();
const { navigate } = useDashboardNavigation();
const { fullBaseUrl } = useBaseUrl();

const resolvedWarning = computed(() => props.warning ?? props.warningText);
const quickstartSnippet = computed(() =>
	buildCurlSnippet({ fullBaseUrl: fullBaseUrl.value }),
);

async function openInPlayground() {
	if (!props.apiKeyId) return;
	props.onDone?.();
	await navigate({
		name: "Playground",
		path: "/playground",
		query: { apiKeyId: props.apiKeyId },
	});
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
      <Alert v-if="resolvedWarning" variant="destructive">
        <AlertCircle class="h-4 w-4"/>
        <AlertDescription>
          {{ resolvedWarning }}
        </AlertDescription>
      </Alert>
      <div class="flex items-center gap-2 p-3 bg-muted rounded-md font-mono text-sm">
        <code class="flex-1 break-words overflow-x-auto" data-testid="api-key-display">{{
            apiKey
          }}</code>
        <CopyButton
          :value="apiKey"
          :copy-label="t('apiKeys.copyKey')"
          :copied-label="t('apiKeys.keyCopied')"
        />
      </div>
      <div class="space-y-1.5">
        <p class="text-xs font-medium text-muted-foreground">
          {{ t("apiKeys.quickstartTitle") }}
        </p>
        <div class="relative rounded-md border bg-muted/50 p-3">
          <div class="absolute right-2 top-2">
            <CopyButton
              :value="quickstartSnippet"
              :copy-label="t('apiKeys.copyQuickstart')"
              :copied-label="t('apiKeys.quickstartCopied')"
            />
          </div>
          <pre
            class="overflow-x-auto pr-10 font-mono text-xs leading-relaxed"
            data-testid="key-quickstart-snippet"
          ><code>{{ quickstartSnippet }}</code></pre>
        </div>
      </div>
    </CardContent>
    <CardFooter v-if="onDone || apiKeyId" class="justify-end gap-2">
      <Button
        v-if="apiKeyId"
        data-testid="key-test-in-playground"
        type="button"
        variant="outline"
        @click="openInPlayground"
      >
        <Terminal class="mr-1.5 h-4 w-4"/>
        {{ t("apiKeys.testInPlayground") }}
      </Button>
      <Button v-if="onDone" type="button" @click="onDone">Done</Button>
    </CardFooter>
  </Card>
</template>

import type { ProviderConnectionResponse } from "@/lib/api";

/**
 * Determines whether a provider connection is currently in a failed/error state
 * (unhealthy health check, expired test status, or OAuth expiration/reauth).
 */
export function isConnectionFailed(
	connection: Partial<
		Pick<ProviderConnectionResponse, "testStatus" | "oauthStatus">
	>,
): boolean {
	return (
		connection.testStatus?.status === "unhealthy" ||
		connection.testStatus?.status === "expired" ||
		connection.oauthStatus === "expired" ||
		connection.oauthStatus === "reauthentication_required"
	);
}

/**
 * Guided Sign in with ChatGPT connect command (ADR-0002, "Guided connect").
 *
 * The dashboard only *displays* a command for the administrator to run in a
 * terminal on their own computer; it never runs it. Both inputs are
 * validated with the same rules as the Rust CLI (`SshTarget::parse` in
 * `apps/rook/src/siwc_cli.rs` and `HostId::parse` in `rook-core`), so the
 * accepted alphabet contains no whitespace, quotes or shell metacharacters
 * and the command needs no quoting. The CLI validates again before acting.
 */

const MAX_HOST_LEN = 253;
const USER = /^[a-z_][a-z0-9_.-]{0,31}$/;
const HOST_CHARS = /^[A-Za-z0-9._-]+$/;
const HOST_ID =
	/^urn:uuid:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

function isValidHost(host: string): boolean {
	return (
		host.length > 0 &&
		host.length <= MAX_HOST_LEN &&
		/^[A-Za-z0-9]/.test(host) &&
		!host.endsWith(".") &&
		!host.includes("..") &&
		HOST_CHARS.test(host)
	);
}

/** `[user@]host`: no options, ports, paths or shell syntax. */
export function isValidSshTarget(raw: string): boolean {
	const at = raw.indexOf("@");
	if (at === -1) return isValidHost(raw);
	return USER.test(raw.slice(0, at)) && isValidHost(raw.slice(at + 1));
}

/** A canonical runtime host ID: `urn:uuid:` + lowercase hyphenated UUID. */
export function isCanonicalHostId(raw: string | null | undefined): boolean {
	return typeof raw === "string" && HOST_ID.test(raw);
}

/** The one guided command, or `null` when either input is invalid. */
export function buildConnectCommand(
	target: string,
	hostId: string | null | undefined,
): string | null {
	if (!isValidSshTarget(target) || !isCanonicalHostId(hostId)) return null;
	return `rook auth siwc connect --to ${target} --expect-host-id ${hostId}`;
}

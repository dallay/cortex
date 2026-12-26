import { describe, expect, it } from "vitest";
import {
	buildConnectCommand,
	isCanonicalHostId,
	isValidSshTarget,
} from "@/lib/siwcConnect";

const HOST_ID = "urn:uuid:11111111-2222-4333-8444-555555555555";

// Mirrors `SshTarget::parse` in apps/rook/src/siwc_cli.rs (same cases).
describe("isValidSshTarget", () => {
	it.each([
		"rook-vm",
		"admin@rook-vm",
		"ops_user@10.0.0.5",
		"deploy@vm.internal.example",
		"_svc@host_alias",
	])("accepts %s", (target) => {
		expect(isValidSshTarget(target)).toBe(true);
	});

	it.each([
		"",
		"-oProxyCommand=sh",
		"-p22",
		"admin@-oProxyCommand=x",
		"-admin@host",
		"host;rm -rf /",
		"host && id",
		"host`id`",
		"$(id)@host",
		"host name",
		"host\nother",
		"user@host:22",
		"user@host/path",
		"ssh://host",
		"user@@host",
		"Admin@host",
		"host.",
		".host",
		"a..b",
		"[::1]",
		"user@",
		"@host",
		"host'",
		'host"',
		"host|x",
		"host>x",
		"a".repeat(254),
		`${"u".repeat(33)}@host`,
	])("rejects %j", (target) => {
		expect(isValidSshTarget(target)).toBe(false);
	});
});

describe("isCanonicalHostId", () => {
	it("accepts only a lowercase urn:uuid", () => {
		expect(isCanonicalHostId(HOST_ID)).toBe(true);
		for (const bad of [
			undefined,
			null,
			"",
			HOST_ID.toUpperCase(),
			"11111111-2222-4333-8444-555555555555",
			`${HOST_ID} `,
			`${HOST_ID};id`,
			"urn:uuid:11111111-2222-4333-8444-55555555555",
		]) {
			expect(isCanonicalHostId(bad), String(bad)).toBe(false);
		}
	});
});

describe("buildConnectCommand", () => {
	it("binds the validated target and host ID in one fixed command", () => {
		expect(buildConnectCommand("admin@rook-vm", HOST_ID)).toBe(
			`rook auth siwc connect --to admin@rook-vm --expect-host-id ${HOST_ID}`,
		);
	});

	it("never produces a command from invalid input", () => {
		expect(buildConnectCommand("host;id", HOST_ID)).toBeNull();
		expect(buildConnectCommand("admin@rook-vm", "urn:uuid:x")).toBeNull();
		expect(buildConnectCommand("admin@rook-vm", undefined)).toBeNull();
		expect(buildConnectCommand(" admin@rook-vm", HOST_ID)).toBeNull();
	});
});

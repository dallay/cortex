import { spawn } from "node:child_process";
import { mkdir, readFile } from "node:fs/promises";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { chromium } from "@playwright/test";

const base = (process.env.CORTEX_SITE_BASE ?? "/").replace(/\/$/, "");
const port = 4329;
const home = `http://127.0.0.1:${port}${base}/`;
const minPerformance = 0.9;
const reports = new URL("../lighthouse-reports/", import.meta.url);

const browser = process.env.CORTEX_CHROME_PATH || chromium.executablePath();
const localChromeFlags = process.env.CORTEX_CHROME_FLAGS || "";
const env = {
	...process.env,
	ASTRO_PREVIEW_BACKGROUND: "0",
	CHROME_PATH: browser,
};
const astro = fileURLToPath(
	new URL("../node_modules/astro/bin/astro.mjs", import.meta.url),
);
const lighthouse = fileURLToPath(
	new URL("../node_modules/lighthouse/cli/index.js", import.meta.url),
);

const preview = spawn(
	process.execPath,
	[astro, "preview", "--host", "127.0.0.1", "--port", String(port)],
	{
		env,
		stdio: "inherit",
	},
);

function run(command, args) {
	return new Promise((resolve, reject) => {
		const child = spawn(command, args, { env, stdio: "inherit" });
		child.once("error", reject);
		child.once("exit", (code) => {
			if (code === 0) resolve();
			else reject(new Error(`Lighthouse exited with code ${code}`));
		});
	});
}

try {
	await mkdir(reports, { recursive: true });
	for (let attempt = 0; ; attempt++) {
		if (preview.exitCode !== null)
			throw new Error("Astro preview exited early.");
		if (
			await fetch(home).then(
				(response) => response.ok,
				() => false,
			)
		)
			break;
		if (attempt === 99) throw new Error("Astro preview did not start.");
		await delay(250);
	}
	let failures = 0;
	for (const [name, path] of [
		["home", ""],
		["rook", "rook/"],
		["huginn", "huginn/"],
		["muninn", "muninn/"],
	]) {
		const report = new URL(`${name}.json`, reports);
		await run(process.execPath, [
			lighthouse,
			home + path,
			"--only-categories=performance",
			"--throttling-method=simulate",
			`--chrome-flags=--headless ${localChromeFlags}`,
			"--quiet",
			"--output=json",
			`--output-path=${fileURLToPath(report)}`,
		]);
		const result = JSON.parse(await readFile(report, "utf8"));
		const score = result.categories.performance.score;
		const passed = typeof score === "number" && score >= minPerformance;
		console.log(
			`${name}: Lighthouse mobile performance ${score ?? "unavailable"} (minimum ${minPerformance})`,
		);
		if (!passed) failures++;
	}
	if (failures) process.exitCode = 1;
} finally {
	preview.kill();
}

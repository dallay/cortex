import { describe, expect, it } from "vitest";
import playgroundSource from "./views/PlaygroundView.vue?raw";

const uiSources = import.meta.glob<string>("./components/ui/**/*.{vue,ts}", {
	query: "?raw",
	import: "default",
	eager: true,
});

const fsSpecifier = ["node", "fs"].join(":");
const { readFileSync } = (await import(/* @vite-ignore */ fsSpecifier)) as {
	readFileSync(path: string, encoding: "utf8"): string;
};
const styleCss = readFileSync("resources/js/style.css", "utf8");

interface Rgba {
	r: number;
	g: number;
	b: number;
	a: number;
}

function clamp01(value: number): number {
	return Math.min(1, Math.max(0, value));
}

function linearToSrgb(channel: number): number {
	const c = clamp01(channel);
	return c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055;
}

function srgbToLinear(channel: number): number {
	const c = clamp01(channel);
	return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

function parseOklchToken(rawValue: string): Rgba {
	const trimmed = rawValue.trim();
	const prefix = "oklch";
	if (!trimmed.startsWith(prefix) || !trimmed.endsWith(")")) {
		throw new Error(`Unsupported color token format: ${rawValue}`);
	}
	const openIdx = trimmed.indexOf("(");
	if (openIdx !== prefix.length) {
		throw new Error(`Malformed token syntax: ${rawValue}`);
	}
	const inner = trimmed.slice(openIdx + 1, -1).trim();
	const [coordsPart, alphaPart] = inner.split("/").map((part) => part.trim());
	const [lStr, cStr, hStr] = coordsPart.split(/\s+/);

	const L = lStr.endsWith("%")
		? Number.parseFloat(lStr) / 100
		: Number.parseFloat(lStr);
	const C = Number.parseFloat(cStr);
	const H = Number.parseFloat(hStr) * (Math.PI / 180);

	let a = 1;
	if (alphaPart !== undefined) {
		a = alphaPart.endsWith("%")
			? Number.parseFloat(alphaPart) / 100
			: Number.parseFloat(alphaPart);
	}

	const okA = C * Math.cos(H);
	const okB = C * Math.sin(H);

	const l_ = L + 0.3963377774 * okA + 0.2158037573 * okB;
	const m_ = L - 0.1055613458 * okA - 0.0638541728 * okB;
	const s_ = L - 0.0894841775 * okA - 1.291485548 * okB;

	const l = l_ * l_ * l_;
	const m = m_ * m_ * m_;
	const s = s_ * s_ * s_;

	const linR = +4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
	const linG = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
	const linB = -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s;

	return {
		r: linearToSrgb(linR),
		g: linearToSrgb(linG),
		b: linearToSrgb(linB),
		a: clamp01(a),
	};
}

function compositeOver(fg: Rgba, bg: Rgba, opacityOverride?: number): Rgba {
	const alpha = opacityOverride ?? fg.a;
	return {
		r: fg.r * alpha + bg.r * (1 - alpha),
		g: fg.g * alpha + bg.g * (1 - alpha),
		b: fg.b * alpha + bg.b * (1 - alpha),
		a: 1,
	};
}

function relativeLuminance(color: Rgba): number {
	const r = srgbToLinear(color.r);
	const g = srgbToLinear(color.g);
	const b = srgbToLinear(color.b);
	return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrastRatio(a: Rgba, b: Rgba): number {
	const l1 = relativeLuminance(a);
	const l2 = relativeLuminance(b);
	const lighter = Math.max(l1, l2);
	const darker = Math.min(l1, l2);
	return (lighter + 0.05) / (darker + 0.05);
}

function extractThemeTokens(
	css: string,
	selector: ":root" | ".dark",
): Record<string, string> {
	const escaped = selector.replace(".", "\\.");
	const blockMatch = css.match(new RegExp(`${escaped}\\s*\\{([\\s\\S]*?)\\}`));
	if (!blockMatch) {
		throw new Error(`Could not find ${selector} block in style.css`);
	}
	const tokens: Record<string, string> = {};
	for (const match of blockMatch[1].matchAll(
		/(--[a-z0-9-]+)\s*:\s*([^;]+);/g,
	)) {
		tokens[match[1]] = match[2].trim();
	}
	return tokens;
}

describe("Rook OKLCH contrast tokens and focus indicators", () => {
	const light = extractThemeTokens(styleCss, ":root");
	const dark = extractThemeTokens(styleCss, ".dark");
	const white: Rgba = { r: 1, g: 1, b: 1, a: 1 };

	const colorOf = (tokens: Record<string, string>, name: string): Rgba =>
		parseOklchToken(tokens[name]);

	it("meets WCAG 2.2 AA contrast for all 25 audited light and dark token pairs", () => {
		const lightBg = colorOf(light, "--background");
		const lightCard = colorOf(light, "--card");
		const lightMuted = colorOf(light, "--muted");
		const lightBorder = colorOf(light, "--border");
		const lightInput = colorOf(light, "--input");
		const lightSidebarBorder = colorOf(light, "--sidebar-border");
		const lightPrimary = colorOf(light, "--primary");
		const lightPrimaryFg = colorOf(light, "--primary-foreground");
		const lightRing = colorOf(light, "--ring");
		const lightDestructive = colorOf(light, "--destructive");

		const darkBg = colorOf(dark, "--background");
		const darkCard = colorOf(dark, "--card");
		const darkMuted = colorOf(dark, "--muted");
		const darkFg = colorOf(dark, "--foreground");
		const darkBorder = colorOf(dark, "--border");
		const darkInput = colorOf(dark, "--input");
		const darkSidebarBorder = colorOf(dark, "--sidebar-border");
		const darkPrimary = colorOf(dark, "--primary");
		const darkPrimaryFg = colorOf(dark, "--primary-foreground");
		const darkRing = colorOf(dark, "--ring");
		const darkDestructive = colorOf(dark, "--destructive");

		const auditedPairs: Array<{
			name: string;
			ratio: number;
			minimum: number;
		}> = [
			// Light theme borders & controls (SC 1.4.11 >= 3.0:1)
			{
				name: "light --border on --background",
				ratio: contrastRatio(compositeOver(lightBorder, lightBg), lightBg),
				minimum: 3.0,
			},
			{
				name: "light --border on --card",
				ratio: contrastRatio(compositeOver(lightBorder, lightCard), lightCard),
				minimum: 3.0,
			},
			{
				name: "light --input on --muted",
				ratio: contrastRatio(compositeOver(lightInput, lightMuted), lightMuted),
				minimum: 3.0,
			},
			{
				name: "light --sidebar-border on --background",
				ratio: contrastRatio(
					compositeOver(lightSidebarBorder, lightBg),
					lightBg,
				),
				minimum: 3.0,
			},
			// Light theme solid focus rings (SC 1.4.11 >= 3.0:1)
			{
				name: "light --ring on --background",
				ratio: contrastRatio(lightRing, lightBg),
				minimum: 3.0,
			},
			{
				name: "light --ring on --card",
				ratio: contrastRatio(lightRing, lightCard),
				minimum: 3.0,
			},
			{
				name: "light --ring on --muted",
				ratio: contrastRatio(lightRing, lightMuted),
				minimum: 3.0,
			},
			// Light theme primary links & buttons (SC 1.4.3 >= 4.5:1)
			{
				name: "light --primary text on --background",
				ratio: contrastRatio(lightPrimary, lightBg),
				minimum: 4.5,
			},
			{
				name: "light --primary text on --card",
				ratio: contrastRatio(lightPrimary, lightCard),
				minimum: 4.5,
			},
			{
				name: "light --primary-foreground on --primary",
				ratio: contrastRatio(lightPrimaryFg, lightPrimary),
				minimum: 4.5,
			},
			{
				name: "light --primary-foreground on hover --primary/90 over --background",
				ratio: contrastRatio(
					lightPrimaryFg,
					compositeOver(lightPrimary, lightBg, 0.9),
				),
				minimum: 4.5,
			},
			// Light theme destructive text & buttons (SC 1.4.3 >= 4.5:1)
			{
				name: "light --destructive text on --background",
				ratio: contrastRatio(lightDestructive, lightBg),
				minimum: 4.5,
			},
			{
				name: "light --destructive text on --card",
				ratio: contrastRatio(lightDestructive, lightCard),
				minimum: 4.5,
			},
			{
				name: "light white text on --destructive",
				ratio: contrastRatio(white, lightDestructive),
				minimum: 4.5,
			},
			{
				name: "light white text on hover --destructive/90 over --background",
				ratio: contrastRatio(
					white,
					compositeOver(lightDestructive, lightBg, 0.9),
				),
				minimum: 4.5,
			},
			// Dark theme borders & controls (SC 1.4.11 >= 3.0:1)
			{
				name: "dark --border on --background",
				ratio: contrastRatio(compositeOver(darkBorder, darkBg), darkBg),
				minimum: 3.0,
			},
			{
				name: "dark --border on --card",
				ratio: contrastRatio(compositeOver(darkBorder, darkCard), darkCard),
				minimum: 3.0,
			},
			{
				name: "dark --input on --muted",
				ratio: contrastRatio(compositeOver(darkInput, darkMuted), darkMuted),
				minimum: 3.0,
			},
			{
				name: "dark --sidebar-border on --background",
				ratio: contrastRatio(compositeOver(darkSidebarBorder, darkBg), darkBg),
				minimum: 3.0,
			},
			{
				name: "dark unchecked Switch thumb (--foreground) on --input",
				ratio: contrastRatio(darkFg, compositeOver(darkInput, darkBg)),
				minimum: 3.0,
			},
			// Dark theme solid focus rings & primary (SC 1.4.11 / SC 1.4.3)
			{
				name: "dark --ring on --background",
				ratio: contrastRatio(darkRing, darkBg),
				minimum: 3.0,
			},
			{
				name: "dark --primary-foreground on --primary",
				ratio: contrastRatio(darkPrimaryFg, darkPrimary),
				minimum: 4.5,
			},
			// Dark theme destructive text & buttons (SC 1.4.3 >= 4.5:1)
			{
				name: "dark --destructive text on --background",
				ratio: contrastRatio(darkDestructive, darkBg),
				minimum: 4.5,
			},
			{
				name: "dark white text on --destructive/60 over --card",
				ratio: contrastRatio(
					white,
					compositeOver(darkDestructive, darkCard, 0.6),
				),
				minimum: 4.5,
			},
			{
				name: "dark white text on hover --destructive/75 over --card",
				ratio: contrastRatio(
					white,
					compositeOver(darkDestructive, darkCard, 0.75),
				),
				minimum: 4.5,
			},
		];

		expect(auditedPairs).toHaveLength(25);
		const failures = auditedPairs.filter((pair) => pair.ratio < pair.minimum);
		expect(failures).toEqual([]);
	});

	it("uses opaque outline-ring in @layer base", () => {
		expect(styleCss).not.toMatch(/outline-ring\/\d+/);
		expect(styleCss).toContain("outline-ring");
	});

	it("removes alpha-diluted focus rings and outlines from all shared UI primitives", () => {
		const offenders: string[] = [];
		const translucentRingPattern =
			/\b(?:[a-z0-9[\]=:-]+:)*(?:ring-ring|ring-destructive|outline-ring)\/\d+\b/g;

		for (const [file, content] of Object.entries(uiSources)) {
			if (file.endsWith(".spec.ts")) {
				continue;
			}
			const matches = content.match(translucentRingPattern);
			if (matches) {
				offenders.push(`${file}: ${matches.join(", ")}`);
			}
		}

		expect(Object.keys(uiSources).length).toBeGreaterThan(20);
		expect(offenders).toEqual([]);
	});

	it("keeps dark unchecked Switch track opaque and destructive hover contrast compliant", () => {
		const switchSource = uiSources["./components/ui/switch/Switch.vue"];
		expect(switchSource).toBeDefined();
		expect(switchSource).not.toContain("dark:data-[state=unchecked]:bg-input/");
		expect(switchSource).toContain("dark:data-[state=unchecked]:bg-input");

		const buttonSource = uiSources["./components/ui/button/index.ts"];
		expect(buttonSource).toBeDefined();
		expect(buttonSource).toContain("dark:bg-destructive/60");
		expect(buttonSource).toContain("dark:hover:bg-destructive/75");

		const badgeSource = uiSources["./components/ui/badge/index.ts"];
		expect(badgeSource).toBeDefined();
		expect(badgeSource).toContain("dark:bg-destructive/60");
		expect(badgeSource).toContain("dark:hover:bg-destructive/75");

		expect(playgroundSource).not.toContain("hover:text-primary/80");
	});
});

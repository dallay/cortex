import huginn
  from "../../../docs/assets/brand/huginn/exports/assets/huginn-isotype-light-bg.svg?url";
import muninn
  from "../../../docs/assets/brand/muninn/exports/assets/muninn-isotype-light-bg.svg?url";
import rook from "../../../docs/assets/brand/rook/exports/assets/rook-isotype-light-bg.svg?url";

export const repository = "https://github.com/dallay/cortex";

export const products = [
  {
    slug: "rook",
    name: "Rook",
    mark: rook,
    id: "01",
    verb: "Route",
    role: "AI gateway",
    description:
        "Send model requests through one OpenAI-compatible endpoint, with provider fallback and an audit trail.",
    sample: "When a provider goes offline",
    docs: `${repository}/blob/main/apps/rook/README.md`,
    notes: ["Provider routing", "Response caching", "Audit logging"],
  },
  {
    slug: "huginn",
    name: "Huginn",
    mark: huginn,
    id: "02",
    verb: "Build",
    role: "Local coding agent",
    description:
        "Work in your codebase from the terminal. Run a focused prompt or keep an interactive session in your workspace.",
    sample: "Ask about your workspace",
    docs: `${repository}/blob/main/apps/huginn/README.md`,
    notes: [
      "Terminal workflows",
      "Workspace-scoped tools",
      "Configurable model provider",
    ],
  },
  {
    slug: "muninn",
    name: "Muninn",
    mark: muninn,
    id: "03",
    verb: "Recall",
    role: "Persistent agent memory",
    description:
        "Store decisions and context in a Neo4j graph and retrieve them from another session using a compatible MCP client.",
    sample: "One decision, two sessions",
    docs: `${repository}/blob/main/apps/muninn/README.md`,
    notes: ["Neo4j graph storage", "MCP over stdio", "Private Docker pilot"],
  },
] as const;

export type Product = (typeof products)[number];

/** Construct internal URLs for root and subdirectory deployments. */
export function sitePath(path = ""): string {
  return `${import.meta.env.BASE_URL.replace(/\/$/, "")}/${path}`;
}

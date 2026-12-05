'use strict';

// Commit-message rule: a commit must not credit an AI tool as an author.
//
// Convention: `.agents/AGENTS.md` — "Use Conventional Commits without AI
// attribution."
//
// The rule reads only attribution lines, never prose. A commit body may discuss
// OpenAI or Claude as a product; a `Co-authored-by:` trailer or a
// "Generated with …" line may not name an AI tool.
//
// Dependency-update bots (Renovate, Dependabot) and other automation are not AI
// authors, so their trailers stay valid.

const AI_TOOLS = [
  'claude',
  'chatgpt',
  'openai',
  'copilot',
  'gemini',
  'cursor',
  'codeium',
  'windsurf',
  'codex',
  'aider',
  'devin',
  'junie',
  'jules',
  'coderabbit',
  'coderabbitai',
  'kerrigan',
  'augment',
  'cline',
  'goose',
];

const AI_TOOL = new RegExp(`\\b(?:${AI_TOOLS.join('|')})\\b`, 'i');
const CO_AUTHOR = /^\s*co-authored-by:\s*(.*)$/i;
const GENERATED = /^\s*(?:generated|written|created|authored)\s+(?:with|by)\s+(.*)$/i;

function aiAttribution(parsed) {
  const lines = [parsed.header, parsed.body, parsed.footer]
      .filter((part) => typeof part === 'string')
      .join('\n')
      .split('\n');
  const problems = [];
  for (const line of lines) {
    const trailer = line.match(CO_AUTHOR);
    if (trailer && AI_TOOL.test(trailer[1])) {
      problems.push(`"${line.trim()}" credits an AI tool as co-author`);
    }
    const generated = line.match(GENERATED);
    if (generated && AI_TOOL.test(generated[1])) {
      problems.push(`"${line.trim()}" credits an AI tool as the author`);
    }
  }
  if (problems.length === 0) {
    return [true];
  }
  return [
    false,
    `${problems.join('; ')}. Remove the attribution; convention: ` +
    '.agents/AGENTS.md (Conventional Commits without AI attribution)',
  ];
}

module.exports = aiAttribution;
module.exports.aiAttribution = aiAttribution;

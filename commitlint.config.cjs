module.exports = {
  extends: ['@commitlint/config-conventional'],
  plugins: [
    {
      rules: {
        'no-ai-attribution': require('./.github/scripts/no-ai-attribution.cjs'),
      },
    },
  ],
  rules: {
    // Convention: .agents/AGENTS.md — Conventional Commits without AI attribution.
    'no-ai-attribution': [2, 'always'],
  },
};

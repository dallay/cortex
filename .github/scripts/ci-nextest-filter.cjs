'use strict';

const separateSuites = new Set(
    ['muninn-c1-exporter', 'muninn-providers', 'muninn']);

function nextestFilter({AFFECTED_RUST, AFFECTED_MODE, AFFECTED_PACKAGES}) {
  if (AFFECTED_RUST !== 'true' || AFFECTED_MODE !== 'packages') {
    return '';
  }
  let packages;
  try {
    packages = JSON.parse(AFFECTED_PACKAGES);
  } catch {
    return '';
  }
  if (!Array.isArray(packages) || packages.length === 0 || packages.some(
      (name) => typeof name !== 'string' || !/^[a-zA-Z0-9_-]+$/.test(name)
          || separateSuites.has(name))) {
    return '';
  }
  return [...new Set(packages)].map((name) => `package(=${name})`).join(' | ');
}

if (require.main === module) {
  process.stdout.write(nextestFilter(process.env));
}
module.exports = {nextestFilter};

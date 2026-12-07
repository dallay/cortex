'use strict';

const fs = require('node:fs');
const path = require('node:path');

const checkout = process.cwd();
const sourceRoot = path.resolve(checkout, process.env.LCOV_SOURCE_ROOT || '.');

for (const report of process.argv.slice(2)) {
  let sources = 0;
  const content = fs.readFileSync(report, 'utf8').replace(/^SF:(.+)$/gm,
      (_, source) => {
        const rootPath = path.resolve(checkout, source);
        const sourcePath = fs.existsSync(rootPath) ? rootPath : path.resolve(
            sourceRoot, source);
        const absolute = fs.realpathSync(sourcePath);
        const relative = path.relative(checkout, absolute);
        if (!relative || relative.startsWith('..' + path.sep)
            || path.isAbsolute(relative)
            || !fs.statSync(absolute).isFile()) {
          throw new Error(`Invalid source path in ${report}: ${source}`);
        }
        sources += 1;
        return 'SF:' + relative;
      });
  if (sources === 0) {
    throw new Error(
        `LCOV report has no source records: ${report}`);
  }
  fs.writeFileSync(report, content);
}

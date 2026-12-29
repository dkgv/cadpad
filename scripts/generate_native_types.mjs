#!/usr/bin/env node
import {writeFile} from 'node:fs/promises';
import path from 'node:path';
import {root, stale} from './native_artifacts.mjs';

if (process.argv.includes('--check')) {
  if (stale.length) {
    for (const [, , hint] of stale) console.error(hint);
    process.exit(1);
  }
  console.log('native TypeScript types and tool schema are current');
} else {
  for (const [target, text] of stale) await writeFile(target, text);
  console.log(stale.length ? `wrote ${stale.map(([target]) => path.relative(root, target)).join(', ')}` : 'generated artifacts are current');
}

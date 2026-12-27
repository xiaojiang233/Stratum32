import { spawnSync } from 'node:child_process';
import { delimiter, resolve } from 'node:path';

const bins = ['bin', 'node_modules/wasm-pack/binary'].map((dir) => resolve('../.tools', dir));
process.env.PATH = [...bins, process.env.PATH].join(delimiter);
const result = spawnSync(
  'wasm-pack',
  [
    'build',
    '../crates/stratum32-wasm',
    '--target',
    'web',
    '--out-dir',
    '../../web/src/pkg',
    '--no-pack',
  ],
  { stdio: 'inherit', windowsHide: true },
);
if (result.error) console.error(result.error.message, 'Install with cargo install wasm-pack --locked');
process.exitCode = result.status ?? 1;

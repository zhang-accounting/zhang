import { existsSync } from 'node:fs';
import path from 'node:path';

const pkgEntry = path.resolve(import.meta.dirname, '../../bindings/editor-wasm/pkg/zhang_editor_wasm.js');

if (!existsSync(pkgEntry)) {
  console.error(
    [
      'Missing bindings/editor-wasm/pkg (required by the raw editor Web Worker).',
      'Build it from the repository root before running `pnpm build`:',
      '  rustup target add wasm32-unknown-unknown',
      '  ./scripts/build-editor-wasm.sh',
    ].join('\n'),
  );
  process.exit(1);
}

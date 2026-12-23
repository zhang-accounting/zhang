import * as esbuild from 'esbuild';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const extensionRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export const repoRoot = resolve(extensionRoot, '..', '..');

let cachedConfigModule;

/**
 * Compile `src/config.ts` via esbuild into a temporary ESM file and import it
 * so tests run identically on Node 20+ without requiring native TS execution flags.
 */
export async function loadConfigModule() {
  if (cachedConfigModule) {
    return cachedConfigModule;
  }
  const tempDir = mkdtempSync(join(tmpdir(), 'zhang-vscode-test-'));
  const outFile = join(tempDir, 'config.mjs');
  try {
    await esbuild.build({
      entryPoints: [resolve(extensionRoot, 'src/config.ts')],
      bundle: true,
      outfile: outFile,
      format: 'esm',
      platform: 'node',
      target: 'node18',
    });
    cachedConfigModule = await import(pathToFileURL(outFile).href);
    return cachedConfigModule;
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
}

import { accessSync, constants as fsConstants, statSync } from 'node:fs';
import { delimiter, extname, join } from 'node:path';

export const DEFAULT_LSP_PATH = 'zhang';
export const DEFAULT_AMOUNT_COLUMN = 52;
export const MIN_AMOUNT_COLUMN = 0;
export const MAX_AMOUNT_COLUMN = 200;
export const DEFAULT_PLUGIN_MODE = 'read';
export const VALID_PLUGIN_MODES = ['off', 'read', 'all'] as const;

export type PluginMode = (typeof VALID_PLUGIN_MODES)[number];

export const CONFIG_SECTION = 'zhang';
export const RESTART_COMMAND_ID = 'zhang.lsp.restart';
export const LEDGER_FILE_WATCH_GLOB = '**/*.{zhang,bean,beancount,bc}';
export const RELEVANT_CONFIG_KEYS = [
  'zhang.lsp.path',
  'zhang.lsp.entryFile',
  'zhang.lsp.args',
  'zhang.format.amountColumn',
  'zhang.lsp.plugins',
] as const;

export interface RawExtensionConfig {
  lspPath?: unknown;
  entryFile?: unknown;
  args?: unknown;
  amountColumn?: unknown;
  plugins?: unknown;
}

export interface ResolvedExtensionConfig {
  lspPath: string;
  entryFile: string | undefined;
  args: string[];
  amountColumn: number;
  plugins: PluginMode;
}

export interface InitializationOptions {
  entryFile: string;
}

/**
 * Clamp and validate `amountColumn` to an integer within `[MIN_AMOUNT_COLUMN, MAX_AMOUNT_COLUMN]`.
 */
export function normalizeAmountColumn(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    return DEFAULT_AMOUNT_COLUMN;
  }
  const truncated = Math.trunc(value);
  if (truncated < MIN_AMOUNT_COLUMN) {
    return MIN_AMOUNT_COLUMN;
  }
  if (truncated > MAX_AMOUNT_COLUMN) {
    return MAX_AMOUNT_COLUMN;
  }
  return truncated;
}

/**
 * Normalize plugin mode to one of `"off" | "read" | "all"`, defaulting to `"read"`.
 */
export function normalizePluginMode(value: unknown): PluginMode {
  if (typeof value !== 'string') {
    return DEFAULT_PLUGIN_MODE;
  }
  const candidate = value.trim().toLowerCase();
  if ((VALID_PLUGIN_MODES as readonly string[]).includes(candidate)) {
    return candidate as PluginMode;
  }
  return DEFAULT_PLUGIN_MODE;
}

/**
 * Parse and normalize raw VS Code workspace configuration values into a validated config object.
 */
export function resolveExtensionConfig(raw: RawExtensionConfig): ResolvedExtensionConfig {
  const lspPath =
    typeof raw.lspPath === 'string' && raw.lspPath.trim().length > 0 ? raw.lspPath.trim() : DEFAULT_LSP_PATH;

  const entryFile =
    typeof raw.entryFile === 'string' && raw.entryFile.trim().length > 0 ? raw.entryFile.trim() : undefined;

  const args = Array.isArray(raw.args)
    ? raw.args.filter((item): item is string => typeof item === 'string' && item.length > 0)
    : [];

  return {
    lspPath,
    entryFile,
    args,
    amountColumn: normalizeAmountColumn(raw.amountColumn),
    plugins: normalizePluginMode(raw.plugins),
  };
}

/**
 * Build CLI arguments for spawning `<lspPath> lsp ...`.
 */
export function buildLspArgs(config: ResolvedExtensionConfig): string[] {
  const args = ['lsp', '--amount-column', String(config.amountColumn), '--plugins', config.plugins];
  if (config.entryFile !== undefined) {
    args.push('--entry', config.entryFile);
  }
  if (config.args.length > 0) {
    args.push(...config.args);
  }
  return args;
}

/**
 * Build LSP `initializationOptions`, forwarding `entryFile` only when configured.
 */
export function buildInitializationOptions(config: ResolvedExtensionConfig): InitializationOptions | undefined {
  if (config.entryFile === undefined) {
    return undefined;
  }
  return { entryFile: config.entryFile };
}

/**
 * Check whether a configuration change event touches any setting that requires restarting the LSP server.
 */
export function isRelevantConfigChange(affectsConfiguration: (section: string) => boolean): boolean {
  return RELEVANT_CONFIG_KEYS.some((key) => affectsConfiguration(key));
}

/**
 * Detect whether a launch failure was caused by a missing executable (`ENOENT`).
 */
export function isBinaryNotFoundError(err: unknown): boolean {
  if (typeof err === 'object' && err !== null) {
    const record = err as { code?: unknown; cause?: unknown; message?: unknown };
    if (record.code === 'ENOENT') {
      return true;
    }
    if (record.cause !== undefined && isBinaryNotFoundError(record.cause)) {
      return true;
    }
    if (typeof record.message === 'string' && /\bENOENT\b/i.test(record.message)) {
      return true;
    }
  }
  return false;
}

/**
 * Format a concise, actionable error message when the language server fails to start.
 */
export function formatStartupErrorMessage(lspPath: string, err: unknown): string {
  if (isBinaryNotFoundError(err)) {
    return `Could not start the Zhang language server because "${lspPath}" was not found. Install the zhang CLI or configure "zhang.lsp.path" in settings.`;
  }
  const detail = err instanceof Error ? err.message : String(err);
  return `Failed to start the Zhang language server ("${lspPath}"): ${detail}`;
}

export interface ExecutableCheckOptions {
  platform?: NodeJS.Platform;
  env?: NodeJS.ProcessEnv;
  isExecutableFile?: (candidate: string) => boolean;
}

function defaultIsExecutableFile(candidate: string, platform: NodeJS.Platform): boolean {
  try {
    const stat = statSync(candidate);
    if (!stat.isFile()) {
      return false;
    }
    accessSync(candidate, platform === 'win32' ? fsConstants.F_OK : fsConstants.X_OK);
    return true;
  } catch {
    return false;
  }
}

function candidateNamesForPlatform(command: string, platform: NodeJS.Platform, env: NodeJS.ProcessEnv): string[] {
  if (platform !== 'win32' || extname(command).length > 0) {
    return [command];
  }
  const rawExts = env.PATHEXT ?? '.COM;.EXE;.BAT;.CMD';
  const exts = rawExts
    .split(';')
    .map((ext) => ext.trim())
    .filter((ext) => ext.length > 0);
  return [command, ...exts.map((ext) => `${command}${ext}`)];
}

/**
 * Resolve `command` either directly (when it contains a path separator) or across `PATH`.
 * Returns the resolved executable path when found, or `undefined` when missing.
 */
export function findExecutable(command: string, options: ExecutableCheckOptions = {}): string | undefined {
  const platform = options.platform ?? process.platform;
  const env = options.env ?? process.env;
  const checkFile = options.isExecutableFile ?? ((candidate) => defaultIsExecutableFile(candidate, platform));

  const trimmed = command.trim();
  if (trimmed.length === 0) {
    return undefined;
  }

  const names = candidateNamesForPlatform(trimmed, platform, env);
  if (trimmed.includes('/') || trimmed.includes('\\')) {
    return names.find((candidate) => checkFile(candidate));
  }

  const rawPath = env.PATH ?? env.Path ?? '';
  const pathDelimiter = platform === 'win32' ? ';' : delimiter;
  const dirs = rawPath
    .split(pathDelimiter)
    .map((dir) => dir.trim().replace(/^"(.*)"$/, '$1'))
    .filter((dir) => dir.length > 0);

  for (const dir of dirs) {
    for (const name of names) {
      const candidate = join(dir, name);
      if (checkFile(candidate)) {
        return candidate;
      }
    }
  }
  return undefined;
}


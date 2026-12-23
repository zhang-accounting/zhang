import { accessSync, constants as fsConstants, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { delimiter, extname, isAbsolute, join, resolve } from 'node:path';

export const DEFAULT_LSP_PATH = 'zhang';
export const DEFAULT_AMOUNT_COLUMN = 52;
export const MIN_AMOUNT_COLUMN = 0;
export const MAX_AMOUNT_COLUMN = 200;
export const DEFAULT_PLUGIN_MODE = 'read';
export const VALID_PLUGIN_MODES = ['off', 'read', 'all'] as const;

export const DEFAULT_STARTUP_TIMEOUT_MS = 10_000;
export const MIN_STARTUP_TIMEOUT_MS = 50;
export const CRASH_WINDOW_MS = 3 * 60 * 1000;
export const MAX_CRASH_RESTARTS = 4;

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

/**
 * Resolve the LSP initialization timeout in milliseconds, honoring `ZHANG_LSP_STARTUP_TIMEOUT_MS`
 * when set to a positive integer.
 */
export function resolveStartupTimeoutMs(env: NodeJS.ProcessEnv = process.env): number {
  const raw = env.ZHANG_LSP_STARTUP_TIMEOUT_MS;
  if (typeof raw !== 'string' || raw.trim().length === 0) {
    return DEFAULT_STARTUP_TIMEOUT_MS;
  }
  const parsed = Number(raw.trim());
  if (!Number.isFinite(parsed) || parsed < MIN_STARTUP_TIMEOUT_MS) {
    return DEFAULT_STARTUP_TIMEOUT_MS;
  }
  return Math.trunc(parsed);
}

/**
 * Sliding-window tracker bounding automatic restarts after unexpected server crashes.
 */
export class CrashRestartTracker {
  private readonly timestamps: number[] = [];

  constructor(
    private readonly maxRestarts: number = MAX_CRASH_RESTARTS,
    private readonly windowMs: number = CRASH_WINDOW_MS,
  ) {}

  /**
   * Record a crash at `nowMs` and return `true` if another automatic restart is allowed.
   */
  recordCrash(nowMs: number = Date.now()): boolean {
    const cutoff = nowMs - this.windowMs;
    while (this.timestamps.length > 0 && this.timestamps[0] <= cutoff) {
      this.timestamps.shift();
    }
    if (this.timestamps.length >= this.maxRestarts) {
      return false;
    }
    this.timestamps.push(nowMs);
    return true;
  }
}

/**
 * Expand a leading `~`, `~/`, or `~\` path segment against `homeDir`.
 */
export function expandHomePath(input: string, homeDir: string = homedir()): string {
  if (input === '~') {
    return homeDir;
  }
  if (input.startsWith('~/') || input.startsWith('~\\')) {
    return join(homeDir, input.slice(2));
  }
  return input;
}

export interface ExecutableCheckOptions {
  platform?: NodeJS.Platform;
  env?: NodeJS.ProcessEnv;
  cwd?: string;
  homeDir?: string;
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

function hasPathSeparator(value: string): boolean {
  return value.includes('/') || value.includes('\\');
}

function isAbsoluteForPlatform(value: string, platform: NodeJS.Platform): boolean {
  if (platform === 'win32') {
    return /^[a-zA-Z]:[\\/]/.test(value) || value.startsWith('\\\\') || value.startsWith('//');
  }
  return isAbsolute(value);
}

/**
 * Resolve `command` to a runnable path:
 * - Expands leading `~` / `~/` / `~\` against `homeDir`.
 * - Resolves relative paths containing a separator against `cwd` (typically the workspace root).
 * - Searches `PATH` (honoring `PATHEXT` on Windows) for bare command names.
 *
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

  const expanded = expandHomePath(trimmed, options.homeDir);
  if (expanded !== trimmed || hasPathSeparator(expanded)) {
    const basePath =
      isAbsoluteForPlatform(expanded, platform) || !options.cwd ? expanded : resolve(options.cwd, expanded);
    const names = candidateNamesForPlatform(basePath, platform, env);
    return names.find((candidate) => checkFile(candidate));
  }

  const names = candidateNamesForPlatform(expanded, platform, env);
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

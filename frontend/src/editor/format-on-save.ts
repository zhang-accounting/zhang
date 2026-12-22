export const FORMAT_ON_SAVE_STORAGE_KEY = 'zhang.rawEdit.formatOnSave';

/** Disabled by default so saving never unexpectedly rewrites unrelated lines in git diffs. */
export const DEFAULT_FORMAT_ON_SAVE = false;

type StorageReader = Pick<Storage, 'getItem'>;
type StorageWriter = Pick<Storage, 'setItem'>;

function defaultStorage(): Storage | null {
  if (typeof window === 'undefined') return null;
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

export function readFormatOnSave(storage: StorageReader | null = defaultStorage()): boolean {
  if (!storage) return DEFAULT_FORMAT_ON_SAVE;
  try {
    return storage.getItem(FORMAT_ON_SAVE_STORAGE_KEY) === 'true';
  } catch {
    return DEFAULT_FORMAT_ON_SAVE;
  }
}

export function writeFormatOnSave(enabled: boolean, storage: StorageWriter | null = defaultStorage()): void {
  if (!storage) return;
  try {
    storage.setItem(FORMAT_ON_SAVE_STORAGE_KEY, enabled ? 'true' : 'false');
  } catch {
    // ignore storage quota or privacy-mode errors
  }
}

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { DEFAULT_FORMAT_ON_SAVE, FORMAT_ON_SAVE_STORAGE_KEY, readFormatOnSave, writeFormatOnSave } from './format-on-save.ts';

function memoryStorage(initial: Record<string, string> = {}) {
  const map = new Map(Object.entries(initial));
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      map.set(key, value);
    },
    dump: () => Object.fromEntries(map),
  };
}

test('format-on-save defaults to disabled', () => {
  assert.equal(DEFAULT_FORMAT_ON_SAVE, false);
  assert.equal(readFormatOnSave(memoryStorage()), false);
  assert.equal(readFormatOnSave(null), false);
});

test('format-on-save persists enabled and disabled states in localStorage', () => {
  const storage = memoryStorage();
  writeFormatOnSave(true, storage);
  assert.equal(storage.dump()[FORMAT_ON_SAVE_STORAGE_KEY], 'true');
  assert.equal(readFormatOnSave(storage), true);

  writeFormatOnSave(false, storage);
  assert.equal(storage.dump()[FORMAT_ON_SAVE_STORAGE_KEY], 'false');
  assert.equal(readFormatOnSave(storage), false);
});

test('format-on-save ignores malformed or inaccessible storage safely', () => {
  assert.equal(readFormatOnSave(memoryStorage({ [FORMAT_ON_SAVE_STORAGE_KEY]: 'yes' })), false);
  const broken = {
    getItem() {
      throw new Error('denied');
    },
    setItem() {
      throw new Error('quota');
    },
  };
  assert.equal(readFormatOnSave(broken), false);
  assert.doesNotThrow(() => writeFormatOnSave(true, broken));
});

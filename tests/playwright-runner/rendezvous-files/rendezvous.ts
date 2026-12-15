import { expect, test } from '@playwright/test';
import { mkdirSync, readdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

export async function rendezvous(name: string): Promise<void> {
  const info = test.info();
  const expected = Number(process.env.EXPECTED_WORKERS);
  expect(info.config.workers).toBe(expected);
  if (expected === 1) {
    expect(info.workerIndex).toBe(0);
    return;
  }

  // Both files must be executing at once to pass the rendezvous.
  const dir = join(tmpdir(), 'bloomery-rendezvous');
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, name), '');
  const deadline = Date.now() + 10000;
  while (Date.now() < deadline) {
    if (readdirSync(dir).length >= 2) return;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error('tests did not run concurrently');
}

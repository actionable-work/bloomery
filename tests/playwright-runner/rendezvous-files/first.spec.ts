import { expect, test } from '@playwright/test';
import { rendezvous } from './rendezvous';

let finished = false;

test('first file checks its worker', async () => {
  await rendezvous('first');
  finished = true;
});

test('the same worker runs this test after the first', () => {
  expect(finished).toBe(true);
});

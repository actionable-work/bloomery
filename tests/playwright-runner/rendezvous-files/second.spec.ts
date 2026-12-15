import { test } from '@playwright/test';
import { rendezvous } from './rendezvous';

test('second file checks its worker', async () => {
  await rendezvous('second');
});

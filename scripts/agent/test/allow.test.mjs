import test from 'node:test';
import assert from 'node:assert/strict';
import { allowedRequest } from '../browser.mjs';

test('the Vite fs dependency path is allowed only under the current cache root', () => {
  const origin = 'http://127.0.0.1:40000';
  const root = 'C:/scratch/cache with spaces';
  const good = `${origin}/@fs/C:/scratch/cache%20with%20spaces/deps/react.js?v=1`;
  assert.equal(allowedRequest(origin, good, 'GET', root), true);
  for (const other of ['other/deps/react.js','other/node_modules/vite/dist/client/env.mjs',
    'cache%20with%20spaces/deps/unrelated/deps/react.js','cache%20with%20spaces']) {
    assert.equal(allowedRequest(origin, `${origin}/@fs/C:/scratch/${other}`, 'GET', root), false, other);
  }
});

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { expiresAt, grantChoices, grantSummary, shareState } from '../src/lib/shares.ts';

const scopes = [
  { id: 'a', name: 'app', path: '~/app', created_at: '' },
  { id: 'b', name: 'docs', path: '~/docs', created_at: '' },
  { id: 'c', name: 'private', path: '~/private', created_at: '' },
];

test('the summary lists granted directories in directory order', () => {
  const share = { grants: [{ scope_id: 'b', level: 'read' }, { scope_id: 'a', level: 'write' }, { scope_id: 'c', level: 'write', risky: true }] };
  assert.equal(grantSummary(share, scopes), 'app 读写 · docs 只读 · private 读写·危险操作');
  assert.equal(grantSummary({ grants: [] }, scopes), '未开放目录');
  assert.equal(grantSummary({ grants: [{ scope_id: 'gone', level: 'read' }] }, scopes), '未开放目录');
});

test('a share is usable only while enabled and not expired', () => {
  assert.equal(shareState({ enabled: true, expired: false }), 'active');
  assert.equal(shareState({ enabled: false, expired: true }), 'disabled');
  assert.equal(shareState({ enabled: true, expired: true }), 'expired');
  assert.equal(shareState({ enabled: true, expired: false }, true), 'paused');
  assert.equal(shareState({ enabled: false, expired: false }, true), 'disabled');
});

test('expiry choices map to a time from now, none, or the current value', () => {
  const now = Date.UTC(2026, 0, 1);
  assert.equal(expiresAt('7', null, now), '2026-01-08T00:00:00.000Z');
  assert.equal(expiresAt('never', '2026-02-01T00:00:00Z', now), null);
  assert.equal(expiresAt('keep', '2026-02-01T00:00:00Z', now), '2026-02-01T00:00:00Z');
});

test('a share gets read or write, never command execution', () => {
  assert.deepEqual(grantChoices.map(c => c.value), ['none', 'read', 'write']);
});

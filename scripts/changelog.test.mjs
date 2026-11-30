import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import assert from 'node:assert/strict';

test('CHANGELOG.md has notes for the current version', () => {
  const { version } = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
  const changelog = readFileSync(new URL('../CHANGELOG.md', import.meta.url), 'utf8');
  const section = changelog.split(/^## /m).find(part => part.split('\n')[0].trim() === version);
  assert.ok(section?.split('\n').slice(1).join('\n').trim(), `CHANGELOG.md needs a "## ${version}" section`);
});

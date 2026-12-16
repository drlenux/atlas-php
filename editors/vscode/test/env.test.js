'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { parseEnv, loadConnection, agentEnvironment, createEnvFile, ConfigError } = require('../lib/env');

function project(files = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'atlas-env-'));
  for (const [name, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
    fs.writeFileSync(path.join(root, name), text);
  }
  return root;
}

test('parses comments, export, quotes, CRLF and values with =', () => {
  assert.deepEqual(
    parseEnv('# note\r\nexport A=1\r\nB="two # words"\nC=\'x\'\nD=a=b  # tail\nE=a#b\nEMPTY=\nbroken\n'),
    { A: '1', B: 'two # words', C: 'x', D: 'a=b', E: 'a#b', EMPTY: '' },
  );
});

test('VSCODE-01: port and tokens come from the file, not the process', t => {
  process.env.ATLAS_AGENT_TOKEN = 'other-project';
  t.after(() => delete process.env.ATLAS_AGENT_TOKEN);
  const root = project({ '.atlas/.env': 'ATLAS_HOST_PORT=8090\nATLAS_AGENT_TOKEN=agent\nATLAS_REVIEW_TOKEN=review\n' });
  assert.deepEqual(loadConnection(root), {
    root, url: 'http://127.0.0.1:8090', agentToken: 'agent', reviewToken: 'review',
  });
});

test('VSCODE-01: defaults and an explicit URL', () => {
  assert.equal(loadConnection(project({ '.atlas/.env': 'ATLAS_AGENT_TOKEN=a' })).url, 'http://127.0.0.1:8080');
  assert.equal(loadConnection(project({ '.atlas/.env': 'ATLAS_HOST_PORT=' })).url, 'http://127.0.0.1:8080');
  assert.equal(
    loadConnection(project({ '.atlas/.env': 'ATLAS_HOST_PORT=1\nATLAS_URL=https://atlas.example.com/base/\n' })).url,
    'https://atlas.example.com/base',
  );
});

test('VSCODE-01: invalid address is an error that names the key', () => {
  for (const port of ['0', '65536', '80a', '-1', '1.5']) {
    assert.throws(() => loadConnection(project({ '.atlas/.env': `ATLAS_HOST_PORT=${port}` })),
      error => error instanceof ConfigError && /ATLAS_HOST_PORT/.test(error.message));
  }
  for (const url of ['file:///etc/passwd', 'nonsense']) {
    assert.throws(() => loadConnection(project({ '.atlas/.env': `ATLAS_URL=${url}` })),
      error => error instanceof ConfigError && /ATLAS_URL/.test(error.message));
  }
});

test('a missing file is not an error', () => {
  assert.equal(loadConnection(project()), null);
});

test('VSCODE-02: agents get the agent token only', () => {
  const root = project({ '.atlas/.env': 'ATLAS_HOST_PORT=8090\nATLAS_AGENT_TOKEN=agent\nATLAS_REVIEW_TOKEN=review\nATLAS_POSTGRES_PASSWORD=secret\n' });
  assert.deepEqual(agentEnvironment(root), { ATLAS_AGENT_TOKEN: 'agent', ATLAS_HOST_PORT: '8090' });
  assert.deepEqual(agentEnvironment(project({ '.atlas/.env': 'ATLAS_HOST_PORT=8090' })), {});
  assert.deepEqual(agentEnvironment(project()), {});
});

test('VSCODE-05: creates a private file with connection keys only', () => {
  const root = project({ '.env': 'ATLAS_HOST_PORT=8085\nATLAS_AGENT_TOKEN=agent\nATLAS_REVIEW_TOKEN=review\nATLAS_POSTGRES_PASSWORD=secret\nAPP_KEY=x\n' });
  assert.deepEqual(createEnvFile(root), { path: path.join(root, '.atlas', '.env'), created: true });
  const text = fs.readFileSync(path.join(root, '.atlas/.env'), 'utf8');
  assert.doesNotMatch(text, /secret|APP_KEY|PASSWORD/);
  assert.deepEqual(parseEnv(text), { ATLAS_HOST_PORT: '8085', ATLAS_AGENT_TOKEN: 'agent', ATLAS_REVIEW_TOKEN: 'review' });
  if (process.platform !== 'win32') assert.equal(fs.statSync(path.join(root, '.atlas/.env')).mode & 0o777, 0o600);
});

test('VSCODE-05: without .env the template has empty tokens', () => {
  const root = project();
  createEnvFile(root);
  assert.deepEqual(parseEnv(fs.readFileSync(path.join(root, '.atlas/.env'), 'utf8')),
    { ATLAS_HOST_PORT: '8080', ATLAS_AGENT_TOKEN: '', ATLAS_REVIEW_TOKEN: '' });
});

test('VSCODE-05: an existing file is left alone', () => {
  const root = project({ '.atlas/.env': 'MINE=1\n', '.env': 'ATLAS_AGENT_TOKEN=agent\n' });
  assert.equal(createEnvFile(root).created, false);
  assert.equal(fs.readFileSync(path.join(root, '.atlas/.env'), 'utf8'), 'MINE=1\n');
});

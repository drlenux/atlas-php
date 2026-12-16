'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const http = require('node:http');
const { AtlasClient, AtlasError } = require('../lib/client');

async function server(t, handler) {
  const seen = [];
  const instance = http.createServer((request, response) => {
    seen.push({ method: request.method, url: request.url, authorization: request.headers.authorization });
    handler(request, response);
  });
  await new Promise(done => instance.listen(0, '127.0.0.1', done));
  t.after(() => instance.close());
  return { seen, connection: { url: `http://127.0.0.1:${instance.address().port}`, agentToken: 'agent', reviewToken: 'review' } };
}
const json = (value, status = 200) => (_, response) => {
  response.writeHead(status, { 'content-type': 'application/json' });
  response.end(JSON.stringify(value));
};

test('VSCODE-04: uses the review API with the review token', async t => {
  const { seen, connection } = await server(t, json({ nodes: [] }));
  const client = new AtlasClient(connection);
  await client.search('find me', { mode: 'symbol', kinds: ['method', 'class'] });
  await client.usages('method:a\\B::c/d');
  assert.deepEqual(seen.map(r => r.authorization), ['Bearer review', 'Bearer review']);
  assert.equal(seen[0].url, '/api/search?q=find+me&limit=100&mode=symbol&kinds=method%2Cclass');
  assert.equal(seen[1].url, '/api/context/method%3Aa%5CB%3A%3Ac%2Fd?direction=in&depth=1&detail=summary&include_diagnostics=false');
});

test('VSCODE-06: reindex is a POST', async t => {
  const { seen, connection } = await server(t, json({ reindex_queued: true }, 202));
  await new AtlasClient(connection).reindex();
  assert.deepEqual(seen, [{ method: 'POST', url: '/api/reindex', authorization: 'Bearer review' }]);
});

test('errors are told apart', async t => {
  const rejected = await server(t, json({ error: 'Authentication required' }, 401));
  await assert.rejects(new AtlasClient(rejected.connection).indexing(),
    error => error instanceof AtlasError && error.kind === 'unauthorized' && /ATLAS_REVIEW_TOKEN/.test(error.message));
  const invalid = await server(t, json({ error: { kind: 'invalid_input', message: 'bad q' } }, 400));
  await assert.rejects(new AtlasClient(invalid.connection).indexing(), { kind: 'response', message: /bad q/ });
  const html = await server(t, (_, response) => response.end('<html>'));
  await assert.rejects(new AtlasClient(html.connection).indexing(), { kind: 'response' });
  await assert.rejects(new AtlasClient({ url: 'http://127.0.0.1:1', reviewToken: 'r' }).indexing(),
    error => error.kind === 'offline' && /127\.0\.0\.1:1/.test(error.message));
});

test('a missing review token sends nothing', async t => {
  const { seen, connection } = await server(t, json({}));
  await assert.rejects(new AtlasClient({ ...connection, reviewToken: '' }).indexing(), { kind: 'no-token' });
  assert.equal(seen.length, 0);
});

test('a redirect does not carry the token to another place', async t => {
  const target = await server(t, json({}));
  const source = await server(t, (_, response) => {
    response.writeHead(302, { location: `${target.connection.url}/` });
    response.end();
  });
  await assert.rejects(new AtlasClient(source.connection).indexing(), AtlasError);
  assert.equal(target.seen.length, 0);
});

test('VSCODE-04: declarations follow every page, within a bound', async t => {
  let endless = false;
  const { seen, connection } = await server(t, (request, response) => {
    const page = Number(new URL(request.url, 'http://x').searchParams.get('cursor') || 0);
    json({ nodes: [{ id: page }], next_cursor: endless || page < 2 ? String(page + 1) : null })(request, response);
  });
  const client = new AtlasClient(connection);
  assert.deepEqual(await client.declarations('findModel', ['method']),
    { nodes: [{ id: 0 }, { id: 1 }, { id: 2 }], truncated: false });
  seen.length = 0;
  endless = true;
  const bounded = await client.declarations('findModel', ['method']);
  assert.equal(bounded.truncated, true);
  assert.equal(seen.length, 10);
});

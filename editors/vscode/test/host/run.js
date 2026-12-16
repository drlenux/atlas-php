'use strict';
// Runs test/host/suite.js inside a real VS Code with an empty profile and a fake Atlas.
// VSCODE_BIN overrides the executable. Opens a window for a few seconds.

const { spawn, execFileSync } = require('node:child_process');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');

const binary = process.env.VSCODE_BIN
  || (process.platform === 'darwin' ? '/Applications/Visual Studio Code.app/Contents/MacOS/Code' : 'code');
// Short path: VS Code opens a Unix socket inside the profile.
const temp = fs.mkdtempSync(path.join(process.platform === 'win32' ? os.tmpdir() : '/tmp', 'atlas-vsc-'));
const workspace = path.join(temp, 'project');

const span = (line, end = line) => ({ path: 'app/A.php', start_line: line, end_line: end });
const save = { id: 'method:app\\A::save', kind: 'method', name: 'save', span: span(3, 5) };
const other = { id: 'method:app\\B::save', kind: 'method', name: 'save', span: { path: 'app/B.php', start_line: 1, end_line: 1 } };
const requests = [];
const server = http.createServer((request, response) => {
  let body = '';
  request.on('data', chunk => { body += chunk; });
  request.on('end', () => {
    const url = new URL(request.url, 'http://atlas');
    if (url.pathname === '/test/requests') return response.end(JSON.stringify(requests));
    requests.push({ method: request.method, url: request.url, authorization: request.headers.authorization, rpc: body && JSON.parse(body).method });
    const reply = (value, status = 200) => {
      response.writeHead(status, { 'content-type': 'application/json' });
      response.end(JSON.stringify(value));
    };
    if (url.pathname === '/mcp') {
      if (request.method !== 'POST') return reply({}, 405);
      const rpc = JSON.parse(body);
      // Same checks as `mcp` in src/http.rs.
      const version = request.headers['mcp-protocol-version'];
      const accept = request.headers.accept || '';
      if (version ? version !== '2025-11-25' : rpc.method !== 'initialize') return reply({ error: 'version' }, 400);
      if (!accept.includes('application/json') || !accept.includes('text/event-stream')) return reply({ error: 'accept' }, 406);
      if (rpc.id === undefined) return reply({}, 202);
      const result = {
        initialize: { protocolVersion: '2025-11-25', capabilities: { tools: {} }, serverInfo: { name: 'code-atlas', version: '0' } },
        'tools/list': { tools: [{ name: 'atlas_search', description: 'x', inputSchema: { type: 'object' } }] },
      }[rpc.method] || {};
      return reply({ jsonrpc: '2.0', id: rpc.id, result });
    }
    if (request.headers.authorization !== 'Bearer review-token') return reply({ error: 'Authentication required' }, 401);
    if (url.pathname === '/api/indexing') return reply({ state: 'running', stage: 'analysis', files_completed: 50, files_total: 200 });
    if (url.pathname === '/api/reindex') return reply({ reindex_queued: true }, 202);
    if (url.pathname === '/api/search') return reply({ nodes: [other, save], next_cursor: null });
    return reply({
      root_id: save.id, truncated: false,
      nodes: [save, { id: 's', kind: 'call_site', name: '$a->save()', span: span(8) }],
      edges: [{ kind: 'calls', from: 's', to: save.id }],
    });
  });
});

server.listen(0, '127.0.0.1', () => {
  fs.mkdirSync(path.join(workspace, '.atlas'), { recursive: true });
  fs.mkdirSync(path.join(workspace, 'app'));
  fs.writeFileSync(path.join(workspace, 'app/A.php'),
    '<?php\nclass A {\n    function save() {\n        return 1;\n    }\n}\n$a = new A();\n$a->save();\n');
  fs.writeFileSync(path.join(workspace, '.atlas/.env'),
    `ATLAS_HOST_PORT=${server.address().port}\nATLAS_AGENT_TOKEN=agent-token\nATLAS_REVIEW_TOKEN=review-token\nATLAS_POSTGRES_PASSWORD=secret\n`);
  execFileSync('git', ['init', '-q'], { cwd: workspace });
  const env = { ...process.env, ATLAS_AGENT_TOKEN: 'other-project', ATLAS_TEST_RESULT: path.join(temp, 'result.json') };
  for (const key of Object.keys(env)) if (/^(ELECTRON_|VSCODE_(?!BIN))/.test(key)) delete env[key];
  const child = spawn(binary, [
    workspace,
    `--extensionDevelopmentPath=${path.resolve(__dirname, '../..')}`,
    `--extensionTestsPath=${path.join(__dirname, 'suite.js')}`,
    `--user-data-dir=${path.join(temp, 'u')}`, `--extensions-dir=${path.join(temp, 'x')}`,
    '--disable-workspace-trust', '--skip-welcome', '--skip-release-notes', '--disable-updates', '--disable-gpu',
  ], { env, stdio: process.env.ATLAS_TEST_VERBOSE ? 'inherit' : 'ignore' });
  const timeout = setTimeout(() => child.kill(), 120000);
  child.on('error', error => { console.error(`VS Code не запустился: ${error.message}`); process.exit(1); });
  child.on('exit', () => {
    clearTimeout(timeout);
    server.close();
    let results = [];
    try { results = JSON.parse(fs.readFileSync(env.ATLAS_TEST_RESULT, 'utf8')); } catch { console.error('Нет результата из VS Code'); }
    for (const { name, error } of results) console.log(error ? `not ok - ${name}\n${error}` : `ok - ${name}`);
    fs.rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    process.exit(results.length && results.every(result => !result.error) ? 0 : 1);
  });
});

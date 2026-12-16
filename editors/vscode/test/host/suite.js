'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vscode = require('vscode');

async function until(check, message, timeout = 15000) {
  for (const end = Date.now() + timeout; Date.now() < end;) {
    const value = await check();
    if (value) return value;
    await new Promise(done => setTimeout(done, 100));
  }
  throw new Error(`Не дождались: ${message}`);
}

exports.run = async () => {
  const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
  const envFile = path.join(root, '.atlas/.env');
  const original = fs.readFileSync(envFile, 'utf8');
  const extension = vscode.extensions.getExtension('drlenux.code-atlas');
  const results = [];
  const step = async (name, action) => {
    try { await action(); results.push({ name }); } catch (error) { results.push({ name, error: error.stack }); }
  };
  const port = /PORT=(\d+)/.exec(original)[1];
  const requests = async () => (await fetch(`http://127.0.0.1:${port}/test/requests`)).json();
  let api;

  await step('активируется по .atlas/.env', async () => {
    await until(() => extension.isActive, 'активация');
    api = extension.exports;
  });
  await step('VSCODE-03: строка состояния показывает процент', () => until(() => /25 %/.test(api.status.text), '25 %'));

  await step('VSCODE-02: список MCP без токена, запуск — с agent-токеном', async () => {
    const [listed] = api.mcp.provideMcpServerDefinitions();
    assert.equal(listed.uri.toString(true), `http://127.0.0.1:${port}/mcp`);
    assert.deepEqual(listed.headers, {});
    assert.deepEqual(api.mcp.resolveMcpServerDefinition(listed).headers, { Authorization: 'Bearer agent-token' });
  });

  await step('VSCODE-02: VS Code сам подключается к MCP', async () => {
    const calls = await until(async () => {
      // The server list fills some time after activation; starting a running server does nothing.
      vscode.commands.executeCommand('workbench.mcp.startServer', 'drlenux.code-atlas/atlas', { autoTrustChanges: true });
      await new Promise(done => setTimeout(done, 500));
      const seen = (await requests()).filter(request => request.url === '/mcp');
      return seen.some(request => request.rpc === 'tools/list') && seen;
    }, 'tools/list');
    assert.deepEqual([...new Set(calls.map(call => call.authorization))], ['Bearer agent-token']);
  });

  await step('VSCODE-02: терминал получает только agent-токен', async () => {
    const output = path.join(root, 'terminal.txt');
    const terminal = vscode.window.createTerminal({ name: 'atlas-test', cwd: root });
    terminal.sendText(`env | grep ^ATLAS_ > '${output}.tmp'; mv '${output}.tmp' '${output}'`);
    const text = await until(() => fs.existsSync(output) && fs.readFileSync(output, 'utf8'), 'вывод терминала');
    terminal.dispose();
    assert.match(text, /^ATLAS_AGENT_TOKEN=agent-token$/m);
    assert.match(text, new RegExp(`^ATLAS_HOST_PORT=${port}$`, 'm'));
    assert.doesNotMatch(text, /REVIEW|PASSWORD/);
  });

  await step('VSCODE-04: использования объявления под курсором открываются без выбора', async () => {
    const editor = await vscode.window.showTextDocument(vscode.Uri.file(path.join(root, 'app/A.php')));
    editor.selection = new vscode.Selection(2, 15, 2, 15);
    await vscode.commands.executeCommand('codeAtlas.findUsages');
    const seen = await requests();
    assert.ok(seen.some(request => request.url.startsWith('/api/context/method%3Aapp%5CA%3A%3Asave?')));
    await vscode.commands.executeCommand('closeReferenceSearch');
  });

  await step('VSCODE-06: переиндексация', async () => {
    await vscode.commands.executeCommand('codeAtlas.reindex');
    assert.ok((await requests()).some(request => request.method === 'POST' && request.url === '/api/reindex'));
  });

  await step('VSCODE-01: изменение файла действует без перезагрузки', async () => {
    fs.writeFileSync(envFile, original.replace('agent-token', 'new-agent').replace('review-token', 'wrong'));
    await until(() => /ATLAS_REVIEW_TOKEN/.test(api.status.tooltip), 'отклонённый токен');
    const [server] = api.mcp.provideMcpServerDefinitions();
    assert.equal(api.mcp.resolveMcpServerDefinition(server).headers.Authorization, 'Bearer new-agent');
    fs.writeFileSync(envFile, 'ATLAS_HOST_PORT=1\nATLAS_REVIEW_TOKEN=x\n');
    await until(() => /недоступен/.test(api.status.tooltip), 'недоступный сервер');
    fs.writeFileSync(envFile, 'ATLAS_HOST_PORT=abc\n');
    await until(() => /ATLAS_HOST_PORT/.test(api.status.tooltip), 'неверный порт');
  });

  await step('VSCODE-05: создаёт файл и открывает его', async () => {
    fs.rmSync(envFile);
    await until(() => /нет \.atlas/.test(api.status.tooltip), 'файла нет');
    fs.writeFileSync(path.join(root, '.env'), original);
    vscode.commands.executeCommand('codeAtlas.openEnv');
    await until(() => vscode.window.activeTextEditor?.document.uri.fsPath === envFile, 'открытый .atlas/.env');
    assert.doesNotMatch(fs.readFileSync(envFile, 'utf8'), /secret/);
  });

  fs.writeFileSync(process.env.ATLAS_TEST_RESULT, JSON.stringify(results));
};

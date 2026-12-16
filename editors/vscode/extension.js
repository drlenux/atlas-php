'use strict';
// VS Code adapter: binds the connection, the review API and the graph model to the editor.

const { execFile } = require('node:child_process');
const vscode = require('vscode');
const { ConfigError, loadConnection, agentEnvironment, createEnvFile } = require('./lib/env');
const { AtlasClient, AtlasError } = require('./lib/client');
const graph = require('./lib/graph');

const SEARCH_KINDS = [
  'class', 'interface', 'trait', 'enum', 'method', 'function', 'property',
  'table', 'view', 'route', 'config_key', 'event',
];
const SEARCH_DELAY_MS = 200;
const POLL_RUNNING_MS = 2000;
const POLL_IDLE_MS = 15000;
const IDENTIFIER = /\$?[A-Za-z_\u0080-￿][\w\u0080-￿]*/;
const OPEN_ENV = 'Открыть .atlas/.env';

// ---------------------------------------------------------------- project

function folders() {
  const all = (vscode.workspace.workspaceFolders || []).filter(folder => folder.uri.scheme === 'file');
  const editor = vscode.window.activeTextEditor;
  const active = editor && vscode.workspace.getWorkspaceFolder(editor.document.uri);
  return active ? [active, ...all.filter(folder => folder !== active)] : all;
}

/** Connection of the active folder, else of the first folder that has `.atlas/.env`. */
function currentConnection() {
  for (const folder of folders()) {
    const connection = loadConnection(folder.uri.fsPath);
    if (connection) return connection;
  }
  return null;
}

function requireConnection() {
  const connection = currentConnection();
  if (!connection) throw new ConfigError('В открытой папке нет .atlas/.env');
  return connection;
}

function enabled(feature) {
  return vscode.workspace.getConfiguration('codeAtlas').get(`${feature}.enabled`);
}

/** Shows a failure of a user action, with a way to fix the connection settings. */
async function guarded(action) {
  try {
    return await action();
  } catch (error) {
    const fixable = error instanceof ConfigError || error instanceof AtlasError;
    const choice = await vscode.window.showErrorMessage(`Atlas: ${error.message}`, ...(fixable ? [OPEN_ENV] : []));
    if (choice === OPEN_ENV) await vscode.commands.executeCommand('codeAtlas.openEnv');
    return undefined;
  }
}

// ---------------------------------------------------------------- navigation

function fileUri(root, path) {
  return vscode.Uri.joinPath(vscode.Uri.file(root), path);
}

async function openEntity(root, node) {
  if (!node.span) throw new Error(`У «${graph.entityTitle(node)}» нет места в исходниках`);
  const line = new vscode.Position(node.span.start_line - 1, 0);
  await vscode.window.showTextDocument(fileUri(root, node.span.path), { selection: new vscode.Range(line, line) });
}

function entityItem(node) {
  return {
    label: graph.entityTitle(node),
    description: node.kind,
    detail: node.span && `${node.span.path}:${node.span.start_line}`,
    node,
  };
}

function findEntity() {
  const connection = requireConnection();
  const client = new AtlasClient(connection);
  const picker = vscode.window.createQuickPick();
  let timer;
  let active;

  async function search(text) {
    active?.abort();
    const request = active = new AbortController();
    picker.busy = true;
    try {
      const found = await client.search(text, { kinds: SEARCH_KINDS, signal: request.signal });
      if (request !== active) return;
      // The server has already matched the text; the picker must not filter again.
      picker.items = found.nodes.map(node => ({ ...entityItem(node), alwaysShow: true }));
      picker.title = found.next_cursor ? 'Atlas: показаны первые 100, уточните запрос' : 'Atlas: сущности';
    } catch (error) {
      if (request !== active) return;
      picker.hide();
      guarded(() => { throw error; });
    } finally {
      if (request === active) picker.busy = false;
    }
  }

  picker.title = 'Atlas: сущности';
  picker.placeholder = 'Имя класса, метода, таблицы, маршрута…';
  picker.onDidChangeValue(value => {
    clearTimeout(timer);
    const text = value.trim();
    if (text) {
      timer = setTimeout(search, SEARCH_DELAY_MS, text);
    } else {
      active?.abort();
      active = undefined;
      picker.busy = false;
      picker.items = [];
    }
  });
  picker.onDidAccept(() => {
    const [item] = picker.selectedItems;
    if (!item) return;
    picker.hide();
    guarded(() => openEntity(connection.root, item.node));
  });
  picker.onDidHide(() => {
    clearTimeout(timer);
    active?.abort();
    active = undefined;
    picker.dispose();
  });
  picker.show();
}

async function chooseDeclaration(client, root, editor, name) {
  const position = editor.selection.active;
  const { nodes, truncated } = await client.declarations(name, graph.SYMBOL_KINDS);
  const path = relativePath(root, editor.document.uri);
  const declared = graph.declarationAt(nodes, {
    path, line: position.line + 1, text: editor.document.lineAt(position).text, word: name,
  });
  if (declared) return declared;
  if (!nodes.length) {
    vscode.window.showInformationMessage(`Atlas: в графе нет метода, функции или свойства «${name}».`);
    return undefined;
  }
  if (nodes.length === 1) return nodes[0];
  const picked = await vscode.window.showQuickPick(graph.orderCandidates(nodes, path).map(entityItem), {
    title: `Atlas: какое объявление «${name}»?${truncated ? ' (список неполный)' : ''}`,
    matchOnDetail: true,
  });
  return picked?.node;
}

/** Path as the graph stores it: relative to the project, with `/`. */
function relativePath(root, uri) {
  const base = `${vscode.Uri.file(root).path}/`;
  return uri.path.startsWith(base) ? uri.path.slice(base.length) : uri.path;
}

async function findUsages() {
  const editor = vscode.window.activeTextEditor;
  const range = editor?.document.getWordRangeAtPosition(editor.selection.active, IDENTIFIER);
  if (!range) {
    vscode.window.showInformationMessage('Atlas: поставьте курсор на имя метода, функции или свойства.');
    return;
  }
  const { root, ...connection } = requireConnection();
  const client = new AtlasClient(connection);
  const name = editor.document.getText(range).replace(/^\$/, '');
  const usages = await vscode.window.withProgress(
    { location: vscode.ProgressLocation.Window, title: 'Atlas: ищу использования' },
    async () => {
      const node = await chooseDeclaration(client, root, editor, name);
      return node && { title: graph.entityTitle(node), ...graph.usagesOf(await client.usages(node.id)) };
    },
  );
  if (!usages) return;
  if (!usages.places.length) {
    vscode.window.showInformationMessage(
      `Atlas не знает использований «${usages.title}». Это не доказывает, что код не используется.`,
    );
    return;
  }
  const locations = usages.places.map(place => new vscode.Location(
    fileUri(root, place.path),
    new vscode.Range(place.start - 1, 0, place.start - 1, 0),
  ));
  await vscode.commands.executeCommand('editor.action.peekLocations', editor.document.uri, range.start, locations, 'peek');
  if (usages.truncated) {
    vscode.window.showWarningMessage(`Atlas: показана часть использований «${usages.title}» — сервер усёк ответ.`);
  }
}

// ---------------------------------------------------------------- management

async function openWeb() {
  const { url, reviewToken } = requireConnection();
  await vscode.env.openExternal(vscode.Uri.parse(url));
  if (!reviewToken) return;
  const copy = 'Скопировать токен';
  const choice = await vscode.window.showInformationMessage('Atlas: странице нужен токен разработчика.', copy);
  if (choice === copy) await vscode.env.clipboard.writeText(reviewToken);
}

function ignoredByGit(root) {
  // Exit code 1 means "not ignored"; anything else (no git, no repository) is not a leak.
  return new Promise(resolve => {
    execFile('git', ['check-ignore', '-q', '.atlas/.env'], { cwd: root }, error => resolve(error?.code !== 1));
  });
}

async function openEnv() {
  const root = currentRoot();
  if (!root) throw new Error('Откройте папку проекта');
  const file = createEnvFile(root);
  await vscode.window.showTextDocument(vscode.Uri.file(file.path));
  if (file.created && !(await ignoredByGit(root))) {
    vscode.window.showWarningMessage('Atlas: git не игнорирует .atlas/.env, а в нём токены. Добавьте файл в .gitignore.');
  }
}

/** Folder whose `.atlas/.env` is in use, even when its values are invalid. */
function currentRoot() {
  try {
    const connection = currentConnection();
    if (connection) return connection.root;
  } catch (error) {
    if (!(error instanceof ConfigError)) throw error;
    const broken = folders().find(folder => {
      try { loadConnection(folder.uri.fsPath); return false; } catch { return true; }
    });
    if (broken) return broken.uri.fsPath;
  }
  return folders()[0]?.uri.fsPath;
}

async function menu() {
  const items = [
    ['$(search) Найти сущность', 'codeAtlas.findEntity'],
    ['$(references) Найти использования под курсором', 'codeAtlas.findUsages'],
    ['$(sync) Переиндексировать проект', 'codeAtlas.reindex'],
    ['$(globe) Открыть веб-интерфейс', 'codeAtlas.openWeb'],
    ['$(key) Открыть или создать .atlas/.env', 'codeAtlas.openEnv'],
  ].map(([label, command]) => ({ label, command }));
  const picked = await vscode.window.showQuickPick(items, { title: 'Code Atlas' });
  if (picked) await vscode.commands.executeCommand(picked.command);
}

// ---------------------------------------------------------------- status bar

class Status {
  constructor() {
    this.item = vscode.window.createStatusBarItem('codeAtlas.status', vscode.StatusBarAlignment.Left, 0);
    this.item.name = 'Code Atlas';
    this.item.command = 'codeAtlas.menu';
    this.generation = 0;
  }

  /** Reads the state now and keeps polling while the window is focused. */
  async refresh() {
    const generation = ++this.generation;
    clearTimeout(this.timer);
    const label = await this.read();
    if (generation !== this.generation) return;
    this.item.text = label.text;
    this.item.tooltip = `Code Atlas: ${label.detail}`;
    this.item.backgroundColor = label.problem ? new vscode.ThemeColor('statusBarItem.warningBackground') : undefined;
    this.item.show();
    if (vscode.window.state.focused) {
      this.timer = setTimeout(() => this.refresh(), label.running ? POLL_RUNNING_MS : POLL_IDLE_MS);
    }
  }

  async read() {
    try {
      const connection = currentConnection();
      if (!connection) return { text: '$(key) Atlas', detail: 'нет .atlas/.env' };
      const label = graph.indexingLabel(await new AtlasClient(connection).indexing());
      return { ...label, detail: `${label.detail} · ${connection.url}` };
    } catch (error) {
      const offline = error.kind === 'offline';
      return { text: `$(${offline ? 'debug-disconnect' : 'key'}) Atlas`, detail: error.message, problem: true };
    }
  }

  dispose() {
    this.generation++;
    clearTimeout(this.timer);
    this.item.dispose();
  }
}

// ---------------------------------------------------------------- agents

/** MCP servers of the open folders. The token is added only when a server starts. */
class McpProvider {
  constructor() {
    this.changed = new vscode.EventEmitter();
    this.onDidChangeMcpServerDefinitions = this.changed.event;
  }

  connections() {
    if (!enabled('mcp')) return [];
    const found = new Map();
    for (const folder of folders()) {
      try {
        const connection = loadConnection(folder.uri.fsPath);
        if (connection?.agentToken) found.set(connection.url, { ...connection, name: folder.name });
      } catch {
        // The status bar reports an invalid file.
      }
    }
    return [...found.values()];
  }

  provideMcpServerDefinitions() {
    const connections = this.connections();
    return connections.map(({ url, name }) => new vscode.McpHttpServerDefinition(
      connections.length > 1 ? `atlas (${name})` : 'atlas',
      vscode.Uri.parse(`${url}/mcp`),
    ));
  }

  resolveMcpServerDefinition(server) {
    const connection = this.connections().find(({ url }) => vscode.Uri.parse(`${url}/mcp`).toString() === server.uri.toString());
    if (!connection) return undefined;
    server.headers = { Authorization: `Bearer ${connection.agentToken}` };
    return server;
  }
}

function updateTerminals(collection) {
  collection.persistent = false;
  for (const folder of folders()) {
    const scoped = collection.getScoped({ workspaceFolder: folder });
    scoped.persistent = false;
    scoped.description = 'Подключение к Atlas из .atlas/.env';
    scoped.clear();
    if (!enabled('terminal')) continue;
    try {
      for (const [key, value] of Object.entries(agentEnvironment(folder.uri.fsPath))) scoped.replace(key, value);
    } catch {
      // The status bar reports an unreadable file.
    }
  }
}

// ---------------------------------------------------------------- activation

function activate(context) {
  const status = new Status();
  const mcp = new McpProvider();
  const command = (id, action) => vscode.commands.registerCommand(`codeAtlas.${id}`, () => guarded(action));

  function refresh() {
    updateTerminals(context.environmentVariableCollection);
    mcp.changed.fire();
    let connected = false;
    try { connected = Boolean(currentConnection()); } catch { /* shown in the status bar */ }
    vscode.commands.executeCommand('setContext', 'codeAtlas.connected', connected);
    status.refresh();
  }

  const watcher = vscode.workspace.createFileSystemWatcher('**/.atlas/.env');
  context.subscriptions.push(
    status, mcp.changed, watcher,
    command('menu', menu),
    command('findEntity', findEntity),
    command('findUsages', findUsages),
    command('reindex', async () => {
      await new AtlasClient(requireConnection()).reindex();
      vscode.window.setStatusBarMessage('Atlas: переиндексация поставлена в очередь', 5000);
      status.refresh();
    }),
    command('openWeb', openWeb),
    command('openEnv', openEnv),
    watcher.onDidCreate(refresh), watcher.onDidChange(refresh), watcher.onDidDelete(refresh),
    vscode.workspace.onDidChangeWorkspaceFolders(refresh),
    vscode.workspace.onDidChangeConfiguration(event => { if (event.affectsConfiguration('codeAtlas')) refresh(); }),
    vscode.window.onDidChangeWindowState(state => { if (state.focused) status.refresh(); }),
  );
  // Absent in editors built on an older VS Code.
  if (vscode.lm?.registerMcpServerDefinitionProvider) {
    context.subscriptions.push(vscode.lm.registerMcpServerDefinitionProvider('codeAtlas.mcp', mcp));
  }
  refresh();
  return { status: status.item, mcp }; // for the host test
}

module.exports = { activate };

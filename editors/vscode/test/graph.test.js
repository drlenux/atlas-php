'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { declarationAt, orderCandidates, usagesOf, indexingLabel, entityTitle } = require('../lib/graph');

const method = (owner, file, start, end) => ({
  id: `method:${owner}::save`, kind: 'method', name: 'save', span: { path: file, start_line: start, end_line: end },
});
const here = method('app\\A', 'app/A.php', 10, 20);
const there = method('app\\B', 'app/B.php', 10, 20);

test('VSCODE-04: a cursor on the declaration selects its node', () => {
  const at = { path: 'app/A.php', line: 10, text: '    public function save($x)', word: 'save' };
  assert.equal(declarationAt([there, here], at), here);
});

test('VSCODE-04: a call inside a method of the same name is not its declaration', () => {
  const at = { path: 'app/A.php', line: 12, text: '        return parent::save($x);', word: 'save' };
  assert.equal(declarationAt([there, here], at), undefined);
});

test('VSCODE-04: a property is selected on its own line only', () => {
  const property = { id: 'property:app\\A::$name', kind: 'property', name: 'name', span: { path: 'app/A.php', start_line: 4, end_line: 4 } };
  const at = { path: 'app/A.php', line: 4, text: '    public $name;', word: 'name' };
  assert.equal(declarationAt([property], at), property);
  assert.equal(declarationAt([property], { ...at, line: 5 }), undefined);
});

test('VSCODE-04: candidates of the current file come first', () => {
  assert.deepEqual(orderCandidates([there, here], 'app/A.php'), [here, there]);
});

test('VSCODE-04: usages are calls, reads and writes of the root', () => {
  const site = (id, line) => ({ id, kind: 'call_site', name: '$a->save()', span: { path: 'app/C.php', start_line: line, end_line: line } });
  const context = {
    root_id: here.id, truncated: true,
    nodes: [here, site('s1', 7), site('s2', 3), site('s3', 9)],
    edges: [
      { kind: 'contains', from: 'class:app\\A', to: here.id, span: here.span },
      { kind: 'calls', from: 's1', to: here.id, span: null },
      { kind: 'calls', from: 's1', to: here.id, span: null },
      { kind: 'writes', from: 's2', to: here.id },
      { kind: 'calls', from: 's3', to: there.id },
    ],
  };
  assert.deepEqual(usagesOf(context), {
    truncated: true,
    places: [{ path: 'app/C.php', start: 3, end: 3 }, { path: 'app/C.php', start: 7, end: 7 }],
  });
});

test('VSCODE-03: indexing labels', () => {
  const label = value => indexingLabel({ state: 'completed', files_completed: 0, files_total: null, ...value });
  assert.match(label({ state: 'running', files_completed: 50, files_total: 200 }).text, /25 %/);
  assert.match(label({ state: 'running', files_total: 0 }).text, /^\$\(sync~spin\) Atlas$/);
  assert.match(label({ state: 'failed', error: 'boom' }).detail, /boom/);
  assert.equal(label({ state: 'failed' }).problem, true);
  assert.match(label({ changes_pending: true }).detail, /изменени/i);
  assert.match(label({ state: 'waiting' }).detail, /ожида/i);
  assert.match(label({}).text, /Atlas$/);
});

test('titles keep the class of a member', () => {
  assert.equal(entityTitle(here), 'app\\A::save');
  assert.equal(entityTitle({ id: 'call_site:method:x:call_site:php-struct-v1:0', kind: 'call_site', name: '$a\n  ->save()' }), '$a ->save()');
  assert.equal(entityTitle({ id: 'table:public.users', kind: 'table', name: 'users' }), 'public.users');
});

test('a closure is titled by its name, not by its hash', () => {
  assert.equal(entityTitle({ id: 'function:a/main.php:php-struct-v1:ce3b:1', kind: 'function', name: '{closure}' }), '{closure}');
});

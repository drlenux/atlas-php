'use strict';
// Reading model of the graph for the editor. Pure functions.

const USAGE_EDGES = new Set(['calls', 'reads', 'writes', 'dispatches']);

/** Kinds whose usages can be listed. */
const SYMBOL_KINDS = ['method', 'function', 'property'];

/** The node declared at the cursor `{path, line, text, word}`; line is 1-based. */
function declarationAt(nodes, { path, line, text, word }) {
  // A call inside a method of the same name is also within the method's span.
  const declaresFunction = new RegExp(`\\bfunction\\s+&?\\s*${word}\\b`, 'i').test(text);
  return nodes.find(node => node.span?.path === path
    && node.span.start_line <= line && line <= node.span.end_line
    && (node.kind === 'property' || declaresFunction));
}

function orderCandidates(nodes, path) {
  const local = node => node.span?.path === path;
  return [...nodes.filter(local), ...nodes.filter(node => !local(node))];
}

/** Places that call, read or write the root of a context, ordered and without repeats. */
function usagesOf(context) {
  const nodes = new Map(context.nodes.map(node => [node.id, node]));
  const places = new Map();
  for (const edge of context.edges) {
    if (edge.to !== context.root_id || !USAGE_EDGES.has(edge.kind)) continue;
    const span = nodes.get(edge.from)?.span || edge.span;
    if (!span) continue;
    places.set(`${span.path}:${span.start_line}`, { path: span.path, start: span.start_line, end: span.end_line });
  }
  return {
    truncated: Boolean(context.truncated),
    places: [...places.values()].sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : a.start - b.start)),
  };
}

function entityTitle(node) {
  if (/_site$|^branch$/.test(node.kind)) return String(node.name).replace(/\s+/g, ' ').trim();
  if (node.id.includes(':php-struct-v1:')) return node.name; // closures have no name of their own
  const prefix = `${node.kind}:`;
  return node.id.startsWith(prefix) ? node.id.slice(prefix.length) : node.name;
}

/** Status bar view of `/api/indexing`. */
function indexingLabel(progress) {
  if (progress.state === 'running') {
    const total = progress.files_total;
    const percent = total ? ` ${Math.floor((progress.files_completed / total) * 100)} %` : '';
    return { text: `$(sync~spin) Atlas${percent}`, detail: `Индексация: ${progress.stage || 'выполняется'}`, running: true };
  }
  if (progress.state === 'failed') {
    return { text: '$(warning) Atlas', detail: `Индексация не удалась: ${progress.error || 'причина не указана'}`, problem: true };
  }
  if (progress.reindex_queued) return { text: '$(sync) Atlas', detail: 'Переиндексация в очереди', running: true };
  if (progress.changes_pending) return { text: '$(sync) Atlas', detail: 'Есть изменения, которые ещё не проиндексированы', running: true };
  if (progress.state === 'waiting') return { text: '$(clock) Atlas', detail: 'Ожидает индексации' };
  return { text: '$(database) Atlas', detail: 'Индекс актуален' };
}

module.exports = { SYMBOL_KINDS, declarationAt, orderCandidates, usagesOf, entityTitle, indexingLabel };

'use strict';
// Review API of the Atlas server. `/mcp` is left to agents: it records every answer as a
// delivery in the usage analytics.

const TIMEOUT_MS = 30000;
const MAX_PAGES = 10;

class AtlasError extends Error {
  /** @param {'no-token'|'unauthorized'|'offline'|'response'} kind */
  constructor(kind, message) {
    super(message);
    this.kind = kind;
  }
}

class AtlasClient {
  constructor(connection) {
    this.connection = connection;
  }

  indexing() {
    return this.#request('/api/indexing');
  }

  reindex() {
    return this.#request('/api/reindex', { method: 'POST' });
  }

  search(text, { mode = 'substring', kinds = [], cursor, signal } = {}) {
    const query = new URLSearchParams({ q: text, limit: '100', mode });
    if (kinds.length) query.set('kinds', kinds.join(','));
    if (cursor) query.set('cursor', cursor);
    return this.#request(`/api/search?${query}`, { signal });
  }

  /** Every declaration with exactly this name: common names take more than one page. */
  async declarations(name, kinds) {
    const nodes = [];
    let cursor;
    for (let page = 0; page < MAX_PAGES; page++) {
      const found = await this.search(name, { mode: 'symbol', kinds, cursor });
      nodes.push(...found.nodes);
      cursor = found.next_cursor;
      if (!cursor) return { nodes, truncated: false };
    }
    return { nodes, truncated: true };
  }

  /** Entity with its direct incoming relations. */
  usages(id) {
    return this.#request(
      `/api/context/${encodeURIComponent(id)}?direction=in&depth=1&detail=summary&include_diagnostics=false`,
    );
  }

  async #request(route, { method = 'GET', signal } = {}) {
    const { url, reviewToken } = this.connection;
    if (!reviewToken) throw new AtlasError('no-token', 'В .atlas/.env не задан ATLAS_REVIEW_TOKEN');
    const timeout = AbortSignal.timeout(TIMEOUT_MS);
    let response;
    let body;
    try {
      response = await fetch(url + route, {
        method,
        headers: { authorization: `Bearer ${reviewToken}` },
        redirect: 'error',
        signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
      });
      body = await response.text();
    } catch (error) {
      if (signal?.aborted) throw error;
      throw new AtlasError('offline', `Atlas недоступен: ${url}`);
    }
    if (response.status === 401) {
      throw new AtlasError('unauthorized', 'Atlas не принял ATLAS_REVIEW_TOKEN из .atlas/.env');
    }
    let value;
    try {
      value = JSON.parse(body);
    } catch {
      throw new AtlasError('response', `${url} ответил не как Atlas (HTTP ${response.status})`);
    }
    if (!response.ok) {
      throw new AtlasError('response', value.error?.message || value.error || `HTTP ${response.status}`);
    }
    return value;
  }
}

module.exports = { AtlasClient, AtlasError };

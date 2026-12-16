'use strict';
// `.atlas/.env`: the Atlas address and tokens. Never falls back to process.env, which may
// hold the token of another project (VS Code inherits the terminal it was started from).

const fs = require('node:fs');
const path = require('node:path');

const CONNECTION_KEYS = ['ATLAS_HOST_PORT', 'ATLAS_URL', 'ATLAS_AGENT_TOKEN', 'ATLAS_REVIEW_TOKEN'];
// The reviewer token approves corrections, so agents must not receive it.
const AGENT_KEYS = ['ATLAS_AGENT_TOKEN', 'ATLAS_HOST_PORT', 'ATLAS_URL'];
const DEFAULT_PORT = '8080';

class ConfigError extends Error {}

function envPath(root) {
  return path.join(root, '.atlas', '.env');
}

function parseEnv(text) {
  const values = {};
  for (const raw of text.split(/\r?\n/)) {
    const match = /^\s*(?:export\s+)?([A-Za-z_]\w*)\s*=\s*(.*)$/.exec(raw);
    if (!match) continue;
    const [, key, rest] = match;
    const quoted = /^(["'])(.*?)\1\s*(?:#.*)?$/.exec(rest);
    values[key] = quoted ? quoted[2] : rest.replace(/(?:^|\s+)#.*$/, '').trim();
  }
  return values;
}

function readEnv(file) {
  try {
    return parseEnv(fs.readFileSync(file, 'utf8'));
  } catch (error) {
    if (error.code === 'ENOENT' || error.code === 'ENOTDIR') return null;
    throw new ConfigError(`Не удалось прочитать ${file}: ${error.message}`);
  }
}

function baseUrl(values) {
  if (values.ATLAS_URL) {
    let url;
    try {
      url = new URL(values.ATLAS_URL);
    } catch {
      throw new ConfigError('ATLAS_URL в .atlas/.env — не адрес');
    }
    if (!['http:', 'https:'].includes(url.protocol)) {
      throw new ConfigError('ATLAS_URL в .atlas/.env должен начинаться с http:// или https://');
    }
    return values.ATLAS_URL.replace(/\/+$/, '');
  }
  const port = values.ATLAS_HOST_PORT || DEFAULT_PORT;
  if (!/^\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535) {
    throw new ConfigError('ATLAS_HOST_PORT в .atlas/.env должен быть числом от 1 до 65535');
  }
  return `http://127.0.0.1:${Number(port)}`;
}

/** Connection of the project at `root`, or null when it has no `.atlas/.env`. */
function loadConnection(root) {
  const values = readEnv(envPath(root));
  return values && {
    root,
    url: baseUrl(values),
    agentToken: values.ATLAS_AGENT_TOKEN || '',
    reviewToken: values.ATLAS_REVIEW_TOKEN || '',
  };
}

/** Variables an agent started in a terminal needs; empty without an agent token. */
function agentEnvironment(root) {
  const values = readEnv(envPath(root));
  if (!values?.ATLAS_AGENT_TOKEN) return {};
  return Object.fromEntries(AGENT_KEYS.filter(key => values[key]).map(key => [key, values[key]]));
}

/** Creates `.atlas/.env` from the connection keys of the project `.env`; keeps an existing file. */
function createEnvFile(root) {
  const file = envPath(root);
  const source = readEnv(path.join(root, '.env')) || {};
  const values = { ATLAS_HOST_PORT: DEFAULT_PORT, ATLAS_AGENT_TOKEN: '', ATLAS_REVIEW_TOKEN: '' };
  for (const key of CONNECTION_KEYS) if (source[key]) values[key] = source[key];
  const text = [
    '# Подключение к Code Atlas. Значения — те же, с которыми запущен сервис atlas.',
    '# Файл содержит секреты: не добавляйте его в git.',
    ...Object.entries(values).map(([key, value]) => `${key}=${/[\s#]/.test(value) ? `"${value}"` : value}`),
    '',
  ].join('\n');
  fs.mkdirSync(path.dirname(file), { recursive: true });
  try {
    fs.writeFileSync(file, text, { flag: 'wx', mode: 0o600 });
    return { path: file, created: true };
  } catch (error) {
    if (error.code === 'EEXIST') return { path: file, created: false };
    throw error;
  }
}

module.exports = { ConfigError, parseEnv, envPath, loadConnection, agentEnvironment, createEnvFile };

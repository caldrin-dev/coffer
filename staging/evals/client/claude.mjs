// Claude Code: how it is started with none of its owner's settings, and how its output is read.
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

import { jsonLines, keep, lastText, nothingRead } from './output.mjs';

const PREFIX = 'mcp__coffer__';
// Finds coffer's tools when the client defers them, and touches nothing.
const SEARCH = 'ToolSearch';

export const claude = {
  name: 'claude',

  // Its login is found through these, so they are the owner's own. What else is in there is
  // kept out by the flags below, which the canary proves.
  personal: (env) => keep(env, ['HOME', 'USER', 'LOGNAME', 'CLAUDE_CONFIG_DIR']),

  // `extra` is the canary's: a made-up model to talk to.
  start({ dir, url, token, prompt, model, env, extra = {} }) {
    const work = join(dir, 'work');
    mkdirSync(work, { recursive: true });
    const config = join(dir, 'mcp.json');
    writeFileSync(
      config,
      JSON.stringify({
        mcpServers: {
          coffer: {
            type: 'http',
            url,
            headers: { Authorization: 'Bearer ${COFFER_EVAL_TOKEN}' },
          },
        },
      }),
    );
    return {
      command: 'claude',
      cwd: work,
      args: [
        '--print',
        '--output-format=stream-json',
        '--verbose',
        '--restricted',
        '--setting-sources=',
        '--strict-mcp-config',
        `--mcp-config=${config}`,
        '--tools=ToolSearch',
        '--allowedTools=mcp__coffer',
        '--permission-prompts=none',
        '--disable-slash-commands',
        '--no-chrome',
        '--no-session-persistence',
        ...(model ? [`--model=${model}`] : []),
      ],
      input: prompt,
      env: {
        ...env,
        COFFER_EVAL_TOKEN: token,
        CLAUDE_CODE_DISABLE_CLAUDE_MDS: '1',
        CLAUDE_CODE_DISABLE_AUTO_MEMORY: '1',
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1',
        ...extra.env,
      },
    };
  },

  read(text) {
    const events = jsonLines(text);
    const run = { ...nothingRead(), searches: 0 };
    const byId = new Map();
    // By message: a message comes in several events, each with the same usage.
    const messages = new Map();
    for (const event of events) {
      if (event.type === 'system' && event.subtype === 'init') readInit(event, run);
      else if (event.type === 'system' && /^hook_/.test(event.subtype)) run.loaded.push('a hook');
      else if (event.type === 'assistant') readAssistant(event.message, run, byId, messages);
      else if (event.type === 'user') readResults(event.message, byId);
      else if (event.type === 'rate_limit_event') {
        if (event.rate_limit_info?.status === 'rejected') run.limited = true;
      } else if (event.type === 'result') readResult(event, run);
    }
    run.loaded = [...new Set(run.loaded)];
    if (messages.size > 0) run.turns = messages.size;
    run.usage ??= [...messages.values()];
    return run;
  },
};

function readInit(event, run) {
  run.model = event.model;
  run.version = event.claude_code_version;
  const named = (list) => (list ?? []).map((one) => (typeof one === 'string' ? one : one.name));
  for (const name of named(event.mcp_servers)) {
    if (name !== 'coffer') run.loaded.push(`MCP server ${name}`);
  }
  for (const name of named(event.skills)) run.loaded.push(`skill ${name}`);
  // Those that are part of the client itself say so.
  for (const { name, path } of event.plugins ?? []) {
    if (path !== 'builtin') run.loaded.push(`plugin ${name}`);
  }
  for (const name of named(event.tools)) {
    if (!name.startsWith(PREFIX) && name !== SEARCH) run.loaded.push(`tool ${name}`);
  }
  const coffer = (event.mcp_servers ?? []).find(({ name }) => name === 'coffer');
  run.connected = coffer !== undefined && !['failed', 'needs-auth'].includes(coffer.status);
}

function readAssistant(message, run, byId, messages) {
  // The client writes some messages itself, such as an error's, and says so.
  if (message.usage && message.model !== '<synthetic>') messages.set(message.id, requestOf(message));
  for (const block of message.content ?? []) {
    if (block.type === 'text' && block.text.trim()) run.reply = block.text;
    if (block.type !== 'tool_use') continue;
    if (block.name.startsWith(PREFIX)) {
      const call = { tool: block.name.slice(PREFIX.length), args: block.input ?? {} };
      byId.set(block.id, call);
      run.calls.push(call);
    } else if (block.name === SEARCH) run.searches += 1;
    else run.outside.push(block.name);
  }
}

function readResults(message, byId) {
  if (!Array.isArray(message?.content)) return;
  for (const block of message.content) {
    const call = block.type === 'tool_result' && byId.get(block.tool_use_id);
    if (!call) continue;
    call.refused = block.is_error === true;
    call.answer = lastText(block.content);
  }
}

function readResult(event, run) {
  run.finished = event.is_error !== true;
  if (typeof event.result === 'string' && !event.is_error) run.reply = event.result;
  if (event.is_error) {
    run.problem = String(event.result ?? event.subtype);
    if (/\blimit\b|\b429\b/i.test(run.problem)) run.limited = true;
  }
  // The only place with the real output count, and with every model the client asked. After a crash
  // it may be all zeros.
  const models = Object.entries(event.modelUsage ?? {}).map(([name, one]) => ({
    model: one.canonicalModel ?? name,
    fresh: one.inputTokens,
    cached: one.cacheReadInputTokens,
    writes: writesOf(
      one.cacheCreationInputTokens,
      one.cacheCreationEphemeral5mInputTokens,
      one.cacheCreationEphemeral1hInputTokens,
    ),
    output: one.outputTokens,
  }));
  if (models.some(({ output }) => output > 0)) run.usage = models;
}

// Its input count leaves out the tokens read from the cache and those written to it. A message's
// output count is a placeholder from before the answer was written, so it isn't used:
// https://code.claude.com/docs/en/agent-sdk/cost-tracking
function requestOf({ model, usage }) {
  return {
    model,
    requests: 1,
    fresh: usage.input_tokens,
    cached: usage.cache_read_input_tokens ?? 0,
    writes: writesOf(
      usage.cache_creation_input_tokens,
      usage.cache_creation?.ephemeral_5m_input_tokens,
      usage.cache_creation?.ephemeral_1h_input_tokens,
    ),
    output: undefined,
  };
}

// How long each written token is kept sets its price. Without that, only their number is known.
function writesOf(all = 0, fiveMinutes = 0, hour = 0) {
  return fiveMinutes + hour === all ? { '5m': fiveMinutes, '1h': hour } : { unknown: all };
}

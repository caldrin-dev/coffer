// Claude Code: how it is started with none of its owner's settings, and how its output is read.
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

import { jsonLines, keep, lastText, noTokens } from './output.mjs';

const PREFIX = 'mcp__coffer__';
// Finds coffer's tools when the client defers them, and touches nothing.
const HARMLESS = new Set(['ToolSearch']);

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
    const run = {
      model: undefined,
      calls: [],
      reply: '',
      tokens: undefined,
      outside: [],
      loaded: [],
      limited: false,
      finished: false,
    };
    const byId = new Map();
    const usage = new Map();
    for (const event of events) {
      if (event.type === 'system' && event.subtype === 'init') readInit(event, run);
      else if (event.type === 'system' && /^hook_/.test(event.subtype)) run.loaded.push('a hook');
      else if (event.type === 'assistant') readAssistant(event.message, run, byId, usage);
      else if (event.type === 'user') readResults(event.message, byId);
      else if (event.type === 'rate_limit_event') {
        if (event.rate_limit_info?.status === 'rejected') run.limited = true;
      } else if (event.type === 'result') readResult(event, run);
    }
    run.loaded = [...new Set(run.loaded)];
    run.tokens ??= sumUsage([...usage.values()]);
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
    if (!name.startsWith(PREFIX) && !HARMLESS.has(name)) run.loaded.push(`tool ${name}`);
  }
  const coffer = (event.mcp_servers ?? []).find(({ name }) => name === 'coffer');
  run.connected = coffer !== undefined && !['failed', 'needs-auth'].includes(coffer.status);
}

function readAssistant(message, run, byId, usage) {
  if (message.usage) usage.set(message.id, message.usage);
  for (const block of message.content ?? []) {
    if (block.type === 'text' && block.text.trim()) run.reply = block.text;
    if (block.type !== 'tool_use') continue;
    if (block.name.startsWith(PREFIX)) {
      const call = { tool: block.name.slice(PREFIX.length), args: block.input ?? {} };
      byId.set(block.id, call);
      run.calls.push(call);
    } else if (!HARMLESS.has(block.name)) run.outside.push(block.name);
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
  const models = Object.values(event.modelUsage ?? {});
  if (models.length > 0) {
    run.tokens = noTokens();
    for (const one of models) {
      run.tokens.fresh += one.inputTokens + one.cacheCreationInputTokens;
      run.tokens.cached += one.cacheReadInputTokens;
      run.tokens.output += one.outputTokens;
    }
  } else if (event.usage) run.tokens = sumUsage([event.usage]);
}

function sumUsage(all) {
  if (all.length === 0) return undefined;
  const tokens = noTokens();
  for (const one of all) {
    tokens.fresh += (one.input_tokens ?? 0) + (one.cache_creation_input_tokens ?? 0);
    tokens.cached += one.cache_read_input_tokens ?? 0;
    tokens.output += one.output_tokens ?? 0;
  }
  return tokens;
}

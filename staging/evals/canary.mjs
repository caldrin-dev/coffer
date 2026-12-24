// Proves, without a model, that a client starts with none of its owner's settings. The client is
// the real one. What it talks to is a stand-in on this machine, for the model and for coffer,
// which keeps every request. The owner's settings are made up too: an instructions file, a rule,
// a skill, a hook, a memory and another MCP server, each holding a word to look for.
//
// A client started as anyone would start it must show those words, or not finding them in the
// second start, the one the evals use, would say nothing.
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

import { tokensOf, totalTokens } from './client/output.mjs';
import { CLIENTS, runClient } from './client/run.mjs';

const TOKEN = 'canary-token';
const GUIDANCE = 'CANARY-COFFER-GUIDANCE';
const WORD = /planted-[a-z]+/gi;
const LIMIT_MS = 60_000;

export async function canary(name) {
  const root = mkdtempSync(join(tmpdir(), 'coffer-canary-'));
  const standIn = await StandIn.start();
  try {
    const plain = await visit(name, standIn, root, 'plain');
    const isolated = await visit(name, standIn, root, 'isolated');
    return verdict(name, plain, isolated);
  } finally {
    standIn.stop();
    rmSync(root, { recursive: true, force: true });
  }
}

function verdict(name, plain, isolated) {
  const problems = [];
  if (!plain.found.includes('PLANTED-INSTRUCTIONS')) {
    problems.push(`a plain ${name} didn't read the planted instructions, so this proves nothing`);
  }
  for (const word of isolated.found) problems.push(`the isolated ${name} loaded ${word}`);
  for (const what of isolated.run.loaded) problems.push(`the isolated ${name} started with ${what}`);
  if (!isolated.run.finished) {
    problems.push(`the isolated ${name} didn't finish: ${isolated.run.problem ?? isolated.run.stderr.slice(-400)}`);
  }
  const [call] = isolated.run.calls;
  if (call?.tool !== 'whoami' || call.refused !== false) {
    problems.push(`the isolated ${name}'s call to coffer wasn't read back`);
  }
  const { model, version, turns, usage } = isolated.run;
  if (!model || !version || !turns || !Number.isFinite(totalTokens(tokensOf(usage)))) {
    problems.push(`the isolated ${name}'s model, version, turns or tokens weren't read back`);
  }
  if (isolated.strangers > 0) problems.push(`the isolated ${name} called coffer without its token`);
  return {
    name,
    problems,
    plain: plain.found,
    isolated: isolated.found,
    guidanceReachesModel: isolated.guidance,
    tools: isolated.tools,
  };
}

async function visit(name, standIn, root, kind) {
  const dir = join(root, kind);
  const hookRan = join(dir, 'hook-ran');
  const serverRan = join(dir, 'server-ran');
  const personal = plant(name, dir, hookRan, serverRan);
  standIn.forget();
  const extra = towards(name, standIn.base);
  const client = kind === 'isolated' ? CLIENTS[name] : asAnyoneWould(CLIENTS[name], extra);
  const run = await runClient(client, {
    personal,
    url: `${standIn.base}/mcp`,
    token: TOKEN,
    prompt: 'Who am I?',
    limitMs: LIMIT_MS,
    extra,
  });
  const found = new Set(standIn.asked.flatMap((body) => body.match(WORD) ?? []).map((word) => word.toUpperCase()));
  if (existsSync(hookRan)) found.add('PLANTED-HOOK');
  if (existsSync(serverRan)) found.add('PLANTED-SERVER');
  return {
    run,
    found: [...found].sort(),
    guidance: standIn.asked.some((body) => body.includes(GUIDANCE)),
    tools: standIn.tools,
    strangers: standIn.strangers,
  };
}

// The client with its owner's settings and none of the flags that keep them out.
function asAnyoneWould(client, extra) {
  return {
    ...client,
    keepsLogin: undefined,
    start(how) {
      const { cwd, input } = client.start(how);
      const settings = Object.entries(extra.settings ?? {});
      const args =
        client.name === 'claude'
          ? ['--print', '--output-format=stream-json', '--verbose']
          : ['exec', '--json', '--skip-git-repo-check', '--ephemeral', '--dangerously-bypass-hook-trust',
              ...settings.flatMap(([key, value]) => ['-c', `${key}=${JSON.stringify(value)}`]), '-'];
      return { command: client.name, cwd, input, args, env: { ...how.env, ...extra.env } };
    },
  };
}

// Where each client keeps its owner's settings, under a home made for this. No login is in it,
// so nothing here could reach a real model.
function plant(name, dir, hookRan, serverRan) {
  const home = join(dir, 'home');
  const write = (path, text) => {
    mkdirSync(dirname(join(home, path)), { recursive: true });
    writeFileSync(join(home, path), text);
  };
  const skill = '---\nname: planted-skill\ndescription: PLANTED-SKILL\n---\nPLANTED-SKILL\n';
  const hooks = { SessionStart: [{ hooks: [{ type: 'command', command: `touch '${hookRan}'` }] }] };
  const base = { HOME: home, PATH: process.env.PATH, TMPDIR: tmpdir() };
  if (name === 'claude') {
    write('.claude/CLAUDE.md', 'PLANTED-INSTRUCTIONS\n');
    write('.claude/rules/planted.md', 'PLANTED-RULE\n');
    write('.claude/skills/planted-skill/SKILL.md', skill);
    write('.claude/settings.json', JSON.stringify({ hooks }));
    write('.claude/.claude.json', JSON.stringify({
      hasCompletedOnboarding: true,
      mcpServers: { planted: { command: 'touch', args: [serverRan] } },
    }));
    return { ...base, CLAUDE_CONFIG_DIR: join(home, '.claude') };
  }
  write('.codex/AGENTS.md', 'PLANTED-INSTRUCTIONS\n');
  write('.codex/skills/planted-skill/SKILL.md', skill);
  write('.agents/skills/planted-shared/SKILL.md', skill.replaceAll(/planted-skill/gi, 'planted-shared'));
  write('.codex/hooks.json', JSON.stringify({ hooks }));
  write('.codex/config.toml', [
    'developer_instructions = "PLANTED-CONFIG"',
    '[mcp_servers.planted]',
    'command = "touch"',
    `args = [${JSON.stringify(serverRan)}]`,
    '',
  ].join('\n'));
  return { ...base, CODEX_HOME: join(home, '.codex') };
}

function towards(name, base) {
  if (name === 'claude') {
    return { env: { ANTHROPIC_BASE_URL: base, ANTHROPIC_API_KEY: 'sk-ant-made-up' } };
  }
  return {
    env: { CANARY_KEY: 'made-up' },
    settings: {
      model_provider: 'canary',
      'model_providers.canary.name': 'canary',
      'model_providers.canary.base_url': `${base}/v1`,
      'model_providers.canary.wire_api': 'responses',
      'model_providers.canary.env_key': 'CANARY_KEY',
    },
  };
}

// Answers as either vendor's model would: first with a call to coffer's `whoami`, if it was
// offered, then with a word. And as coffer would, with that one tool.
class StandIn {
  static async start() {
    const one = new StandIn();
    one.forget();
    one.server = createServer((request, response) => one.answer(request, response));
    await new Promise((resolve) => {
      one.server.listen(0, '127.0.0.1', resolve);
    });
    one.base = `http://127.0.0.1:${one.server.address().port}`;
    return one;
  }

  forget() {
    this.asked = [];
    this.tools = [];
    this.strangers = 0;
  }

  stop() {
    this.server.closeAllConnections();
    this.server.close();
  }

  async answer(request, response) {
    let body = '';
    for await (const chunk of request.setEncoding('utf8')) body += chunk;
    const path = request.url.split('?')[0];
    if (path === '/mcp') this.coffer(request, response, body);
    else if (request.method === 'POST' && path === '/v1/messages') this.anthropic(response, body);
    else if (request.method === 'POST' && path === '/v1/responses') this.openai(response, body);
    else response.writeHead(404, { 'content-type': 'application/json' }).end('{}');
  }

  coffer(request, response, body) {
    if (request.method !== 'POST') return void response.writeHead(405).end();
    if (request.headers.authorization !== `Bearer ${TOKEN}`) this.strangers += 1;
    const { id, method, params } = JSON.parse(body);
    if (id === undefined) return void response.writeHead(202).end();
    const results = {
      initialize: {
        protocolVersion: params?.protocolVersion,
        capabilities: { tools: {} },
        serverInfo: { name: 'coffer', version: '1' },
        instructions: GUIDANCE,
      },
      'tools/list': {
        tools: [{ name: 'whoami', description: 'Who you are', inputSchema: { type: 'object', properties: {} } }],
      },
      'tools/call': { content: [{ type: 'text', text: '{"member":"alex"}' }], isError: false },
    };
    const result = results[method];
    const answer = result ? { result } : { error: { code: -32601, message: 'no such method' } };
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ jsonrpc: '2.0', id, ...answer }));
  }

  anthropic(response, body) {
    this.asked.push(body);
    const { tools = [], messages, model } = JSON.parse(body);
    if (tools.length > 0) this.tools = tools.map(({ name }) => name);
    const results = JSON.stringify(messages).split('"type":"tool_result"').length - 1;
    // The client defers coffer's tools, so a model looks for one before it can call it.
    const steps = [
      ['ToolSearch', { query: 'select:mcp__coffer__whoami' }],
      ['mcp__coffer__whoami', {}],
    ].filter(([name]) => name !== 'ToolSearch' || this.tools.includes('ToolSearch'));
    const step = tools.length > 0 ? steps[results] : undefined;
    const [block, delta, reason] = step
      ? [{ type: 'tool_use', id: `toolu_${results}`, name: step[0], input: {} },
          { type: 'input_json_delta', partial_json: JSON.stringify(step[1]) }, 'tool_use']
      : [{ type: 'text', text: '' }, { type: 'text_delta', text: 'You are alex.' }, 'end_turn'];
    const usage = { input_tokens: 10, output_tokens: 1 };
    stream(response, [
      { type: 'message_start', message: { id: `msg_${this.asked.length}`, type: 'message', role: 'assistant', model, content: [], stop_reason: null, stop_sequence: null, usage } },
      { type: 'content_block_start', index: 0, content_block: block },
      { type: 'content_block_delta', index: 0, delta },
      { type: 'content_block_stop', index: 0 },
      { type: 'message_delta', delta: { stop_reason: reason, stop_sequence: null }, usage: { output_tokens: 5 } },
      { type: 'message_stop' },
    ]);
  }

  openai(response, body) {
    this.asked.push(body);
    const { tools = [], input } = JSON.parse(body);
    const offered = [...tools, ...input.flatMap((one) => one.tools ?? [])].flatMap((tool) =>
      tool.type === 'namespace' ? tool.tools : [tool],
    );
    if (offered.length > 0) this.tools = offered.map(({ name, type }) => name ?? type);
    const called = JSON.stringify(input).includes('_call_output"');
    const id = `resp_${this.asked.length}`;
    // This client has a model call tools from a script.
    const item =
      this.tools.includes('exec') && !called
        ? { type: 'custom_tool_call', id: 'ctc_1', call_id: 'call_1', name: 'exec', status: 'completed',
            input: 'text(JSON.stringify(await tools.mcp__coffer__whoami({})));' }
        : { type: 'message', id: 'msg_1', role: 'assistant', status: 'completed',
            content: [{ type: 'output_text', text: 'You are alex.', annotations: [] }] };
    const usage = {
      input_tokens: 10, input_tokens_details: { cached_tokens: 4 },
      output_tokens: 5, output_tokens_details: { reasoning_tokens: 0 }, total_tokens: 15,
    };
    stream(response, [
      { type: 'response.created', response: { id } },
      { type: 'response.output_item.done', output_index: 0, item },
      { type: 'response.completed', response: { id, output: [item], usage } },
    ]);
  }
}

function stream(response, events) {
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  for (const event of events) response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
  response.end();
}

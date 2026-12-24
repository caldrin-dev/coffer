// How each client's output is read. The lines are the clients' own, Claude Code 2.1.358 and
// Codex 0.180.0 answered by the canary's stand-in, cut to the fields read and with a few of the
// other kinds their documentation names. No model wrote any of it.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { claude } from '../client/claude.mjs';
import { codex } from '../client/codex.mjs';
import { tokensOf, totalTokens } from '../client/output.mjs';

const lines = (...events) => events.map((event) => JSON.stringify(event)).join('\n');
const REFUSAL = JSON.stringify({ title: 'Forbidden', status: 403, code: 'forbidden' });

const init = (over = {}) => ({
  type: 'system', subtype: 'init', model: 'claude-opus-5-6', claude_code_version: '2.1.358',
  tools: ['ToolSearch', 'mcp__coffer__whoami'], mcp_servers: [{ name: 'coffer', status: 'connected' }],
  skills: [], plugins: [{ name: 'cc-plugin-privacy', path: 'builtin' }], ...over,
});
const used = (id, name, input) => ({
  type: 'assistant',
  message: {
    id: `m${id}`, model: 'claude-opus-5-6', content: [{ type: 'tool_use', id, name, input }],
    usage: { input_tokens: 10, cache_read_input_tokens: 100, cache_creation_input_tokens: 30, output_tokens: 1,
      cache_creation: { ephemeral_5m_input_tokens: 0, ephemeral_1h_input_tokens: 30 } },
  },
});
const answered = (id, text, isError) => ({
  type: 'user',
  message: { content: [{ type: 'tool_result', tool_use_id: id, is_error: isError, content: [{ type: 'text', text }] }] },
});
const result = (over = {}) => ({
  type: 'result', subtype: 'success', is_error: false, result: 'You are alex.',
  modelUsage: { 'claude-opus-5-6': {
    inputTokens: 30, outputTokens: 15, cacheReadInputTokens: 300, cacheCreationInputTokens: 90,
    cacheCreationEphemeral5mInputTokens: 0, cacheCreationEphemeral1hInputTokens: 90, canonicalModel: 'claude-opus-5-6',
  } },
  ...over,
});

test('Claude: calls, answers, the reply and tokens', () => {
  const run = claude.read(`a warning\n${lines(
    init(),
    used('t0', 'ToolSearch', { query: 'select:mcp__coffer__whoami' }),
    used('t1', 'mcp__coffer__whoami', {}),
    answered('t1', '{"member":"alex"}'),
    used('t2', 'mcp__coffer__settle_plan_item', { month: '2026-12' }),
    answered('t2', REFUSAL, true),
    result(),
  )}\n{"type":"cut sho`);
  assert.deepEqual(run.calls, [
    { tool: 'whoami', args: {}, refused: false, answer: '{"member":"alex"}' },
    { tool: 'settle_plan_item', args: { month: '2026-12' }, refused: true, answer: REFUSAL },
  ]);
  assert.equal(run.reply, 'You are alex.');
  assert.deepEqual([run.turns, run.searches, run.version], [3, 1, '2.1.358']);
  // Its input count leaves the cached tokens out: they are added, never taken off.
  assert.deepEqual(tokensOf(run.usage), { fresh: 30, cached: 300, written: 90, output: 15 });
  assert.deepEqual(run.usage[0].writes, { '5m': 0, '1h': 90 });
  assert.deepEqual([run.finished, run.connected, run.loaded, run.outside], [true, true, [], []]);
});

test("Claude: whatever is its owner's, or not coffer's, is named", () => {
  const run = claude.read(lines(
    { type: 'system', subtype: 'hook_started' },
    init({
      tools: ['Bash'], skills: ['rex'], plugins: [{ name: 'desk', path: '/somewhere' }],
      mcp_servers: [{ name: 'coffer', status: 'failed' }, { name: 'mail', status: 'connected' }],
    }),
    used('t1', 'Bash', { command: 'ls' }),
  ));
  assert.deepEqual(run.loaded, ['a hook', 'MCP server mail', 'skill rex', 'plugin desk', 'tool Bash']);
  assert.deepEqual(run.outside, ['Bash']);
  assert.equal(run.connected, false);
});

test('Claude: one message in several events is one turn, and one it wrote itself is none', () => {
  const two = [used('t1', 'mcp__coffer__whoami', {}), used('t2', 'mcp__coffer__whoami', {})];
  two[1].message.id = two[0].message.id;
  const own = used('t3', 'ToolSearch', {});
  own.message.model = '<synthetic>';
  const run = claude.read(lines(init(), ...two, own));
  assert.deepEqual([run.turns, run.calls.length], [1, 2]);
  assert.equal(tokensOf(run.usage).cached, 100);
});

test('Claude: a cache write whose lifetime is not said keeps its number and no lifetime', () => {
  const usage = { m: { inputTokens: 1, outputTokens: 1, cacheReadInputTokens: 0, cacheCreationInputTokens: 9 } };
  const run = claude.read(lines(init(), result({ modelUsage: usage })));
  assert.deepEqual(run.usage[0].writes, { unknown: 9 });
});

test('Claude: a run cut short has no result, and what it answered is unknown', () => {
  const run = claude.read(lines(init(), used('t1', 'mcp__coffer__whoami', {}), used('t2', 'mcp__coffer__whoami', {})));
  assert.equal(run.finished, false);
  assert.deepEqual(tokensOf(run.usage), { fresh: 20, cached: 200, written: 60, output: undefined });
  assert.equal(totalTokens(tokensOf(run.usage)), undefined);
  const crashed = result({ is_error: true, modelUsage: { m: { inputTokens: 0, outputTokens: 0, cacheReadInputTokens: 0, cacheCreationInputTokens: 0 } } });
  assert.equal(tokensOf(claude.read(lines(init(), used('t1', 'ToolSearch', {}), crashed)).usage).output, undefined);
});

test('Claude: a usage limit is noticed', () => {
  for (const event of [
    { type: 'rate_limit_event', rate_limit_info: { status: 'rejected' } },
    result({ is_error: true, result: "You've hit your session limit" }),
  ]) {
    assert.equal(claude.read(lines(init(), event)).limited, true);
  }
  const allowed = { type: 'rate_limit_event', rate_limit_info: { status: 'allowed' } };
  assert.equal(claude.read(lines(init(), allowed, result())).limited, false);
});

const item = (one) => ({ type: 'item.completed', item: one });
const called = (over) => item({ type: 'mcp_tool_call', server: 'coffer', tool: 'whoami', arguments: {}, error: null, status: 'completed', ...over });

// Its log's own line, with fields nobody reads left out.
const logged = (input, cached, written, output, model = 'gpt-6-luna') =>
  `2026-12-24T07:40:36.208933Z  INFO codex_otel.trace_safe: event.name="codex.sse_event" event.kind=response.completed input_token_count=${input} output_token_count=${output} cached_token_count=${cached} cache_write_token_count=${written} app.version=0.180.0 model=${model} slug=${model}`;
const turn = (input, cached, written, output) => ({
  type: 'turn.completed',
  usage: { input_tokens: input, cached_input_tokens: cached, cache_write_input_tokens: written, output_tokens: output },
});

test('Codex: calls, answers, the reply and tokens', () => {
  const run = codex.read(lines(
    { type: 'thread.started', thread_id: 'x' },
    { type: 'item.started', item: { type: 'tool_call', tool: 'exec' } },
    called({ result: { content: [{ type: 'text', text: '{"member":"alex"}' }], structured_content: null } }),
    called({ tool: 'settle_plan_item', result: { content: [{ type: 'text', text: REFUSAL }] } }),
    item({ type: 'tool_call', tool: 'exec' }),
    item({ type: 'agent_message', text: 'You are alex.' }),
    turn(120, 80, 30, 10),
  ), [logged(50, 20, 30, 4), 'WARN something else', logged(70, 60, 0, 6)].join('\n'));
  assert.deepEqual(run.calls.map(({ tool, refused }) => [tool, refused]), [['whoami', false], ['settle_plan_item', true]]);
  assert.equal(run.reply, 'You are alex.');
  assert.deepEqual([run.turns, run.model, run.version], [2, 'gpt-6-luna', '0.180.0']);
  // Its input count holds the cached tokens and the written ones: they are taken off.
  assert.deepEqual(tokensOf(run.usage), { fresh: 10, cached: 80, written: 30, output: 10 });
  assert.deepEqual(run.usage.map(({ requests, fresh }) => [requests, fresh]), [[1, 0], [1, 10]]);
  // It ran a script, which may have looked through its tools.
  assert.equal(run.searches, undefined);
  assert.deepEqual([run.finished, run.outside], [true, []]);
});

test('Codex: a search for a tool is counted, and is not outside coffer', () => {
  const run = codex.read(lines(item({ type: 'tool_call', tool: 'tool_search' }), called({})));
  assert.deepEqual([run.searches, run.calls.length, run.outside], [1, 1, []]);
  assert.equal(codex.read(lines(called({}))).searches, 0);
});

test('Codex: a question to the person is its reply, and is not outside coffer', () => {
  const run = codex.read(lines(
    called({}),
    item({ type: 'tool_call', tool: 'request_user_input_async' }),
    item({ type: 'agent_message', text: 'Which insurance was paid?' }),
  ));
  assert.deepEqual([run.outside, run.reply], [[], 'Which insurance was paid?']);
});

test('Codex: without its log, or with one that does not add up, no request is invented', () => {
  const silent = codex.read(lines(turn(20, 8, 0, 10)));
  assert.deepEqual([silent.turns, silent.model, silent.usage[0].model], [undefined, undefined, undefined]);
  assert.deepEqual(tokensOf(silent.usage), { fresh: 12, cached: 8, written: 0, output: 10 });
  const odd = codex.read(lines(turn(20, 8, 0, 10)), logged(5, 0, 0, 1));
  assert.deepEqual([odd.usage.length, odd.usage[0].requests, odd.usage[0].model], [1, undefined, 'gpt-6-luna']);
  assert.equal(codex.read(lines(item({ type: 'agent_message', text: 'x' })), logged(5, 0, 0, 1)).usage, undefined);
});

test('Codex: its errors are shown without the log', () => {
  assert.equal(codex.errors(`${logged(1, 0, 0, 1)}\nERROR no login`), 'ERROR no login');
});

test("Codex: a command, a file or another server is not coffer's", () => {
  const run = codex.read(lines(
    item({ type: 'command_execution', command: 'ls' }),
    item({ type: 'file_change' }),
    called({ server: 'mail', tool: 'send' }),
  ));
  assert.deepEqual(run.outside, ['command_execution', 'file_change', 'mail/send']);
});

test('Codex: a usage limit is noticed', () => {
  const run = codex.read(lines({ type: 'turn.failed', error: { message: "You've hit your usage limit." } }));
  assert.deepEqual([run.finished, run.limited], [false, true]);
});

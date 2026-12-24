// Codex: how it is started with none of its owner's settings, and how its output is read.
import { existsSync, lstatSync, mkdirSync, symlinkSync } from 'node:fs';
import { join } from 'node:path';

import { isProblem, jsonLines, keep, lastText, nothingRead, tokensOf } from './output.mjs';

const LOGIN = 'auth.json';

// Its events name neither the model nor each request, so they are read from its log: one line a
// request, from the part of the log that holds no prompt, answer or account.
const LOG = 'codex_otel.trace_safe';
const REQUEST = new RegExp(
  `^\\S+ +INFO ${LOG}: event\\.name="codex\\.sse_event" event\\.kind=response\\.completed input_token_count=`,
);
// What the API uses unless asked for another, and Codex doesn't say that it asks.
const CACHE_KEPT = '30m';

export const codex = {
  name: 'codex',

  personal: (env) => ({
    ...keep(env, []),
    CODEX_HOME: env.CODEX_HOME ?? join(env.HOME, '.codex'),
  }),

  // Codex reads the AGENTS.md of its home and the skills of the user's whatever its flags say, so
  // it gets empty ones, holding only a link to its own login.
  start({ dir, url, token, prompt, model, env, extra = {} }) {
    const work = join(dir, 'work');
    const home = join(dir, 'home');
    const codexHome = join(dir, 'codex');
    for (const one of [work, home, codexHome]) mkdirSync(one, { recursive: true });
    const login = join(env.CODEX_HOME, LOGIN);
    if (existsSync(login)) symlinkSync(login, join(codexHome, LOGIN));
    const settings = {
      'mcp_servers.coffer.url': url,
      'mcp_servers.coffer.bearer_token_env_var': 'COFFER_EVAL_TOKEN',
      'mcp_servers.coffer.required': true,
      // Nobody is there to approve a call, and coffer's token already says what it may do.
      'mcp_servers.coffer.default_tools_approval_mode': 'approve',
      approval_policy: 'never',
      'skills.include_instructions': false,
      'skills.bundled.enabled': false,
      ...extra.settings,
    };
    return {
      command: 'codex',
      cwd: work,
      args: [
        'exec',
        '--json',
        '--ignore-user-config',
        '--ignore-rules',
        '--ephemeral',
        '--sandbox=read-only',
        '--skip-git-repo-check',
        '--web-search=disabled',
        '--no-read-memories',
        '--no-subagents',
        ...['shell_tool', 'apps', 'plugins', 'hooks', 'multi_agent', 'image_generation', 'view_image']
          .flatMap((feature) => ['--disable', feature]),
        ...Object.entries(settings).flatMap(([key, value]) => ['-c', `${key}=${JSON.stringify(value)}`]),
        ...(model ? ['--model', model] : []),
        '-',
      ],
      input: prompt,
      env: { ...env, HOME: home, CODEX_HOME: codexHome, COFFER_EVAL_TOKEN: token, RUST_LOG: `error,${LOG}=info`, ...extra.env },
    };
  },

  // If Codex ever replaces the link by a file of its own, that file holds the only good login.
  keepsLogin(dir) {
    const login = join(dir, 'codex', LOGIN);
    return !existsSync(login) || lstatSync(login).isSymbolicLink();
  },

  read(text, log = '') {
    const run = nothingRead();
    let scripts = 0;
    let used;
    for (const event of jsonLines(text)) {
      if (event.type === 'item.completed') {
        if (isScript(event.item)) scripts += 1;
        else readItem(event.item, run);
      }
      else if (event.type === 'turn.completed') {
        run.finished = true;
        used = usageOf(event.usage);
      } else if (event.type === 'turn.failed' || event.type === 'error') {
        run.problem = String(event.error?.message ?? event.message ?? event.type);
        if (/\blimit\b|\b429\b/i.test(run.problem)) run.limited = true;
      }
    }
    // A script can look through the tools it was given, and nothing says whether it did.
    if (scripts === 0) run.searches ??= 0;
    else run.searches = undefined;
    readLog(log, used, run);
    return run;
  },

  // What it wrote to its error output, without the log asked for above.
  errors: (log) => log.split('\n').filter((line) => !line.includes(` ${LOG}: `)).join('\n'),
};

// `exec` runs a script that can only call the tools it was given, each its own item too.
const isScript = ({ type, tool }) => type === 'tool_call' && ['exec', 'wait'].includes(tool);

// How it asks the person or tells them something. The words come as a message of its own too.
const TO_PERSON = ['request_user_input_async', 'send_message_to_user_async'];

function readItem(item, run) {
  if (item.type === 'agent_message') run.reply = item.text;
  else if (item.type === 'mcp_tool_call' && item.server === 'coffer') {
    const answer = item.error?.message ?? lastText(item.result?.content);
    run.calls.push({
      tool: item.tool,
      args: item.arguments ?? {},
      refused:
        item.status === 'failed' ||
        Boolean(item.error) ||
        isProblem(answer),
      answer,
    });
  } else if (item.type === 'mcp_tool_call') run.outside.push(`${item.server}/${item.tool}`);
  else if (item.type === 'tool_call' && item.tool === 'tool_search') run.searches = (run.searches ?? 0) + 1;
  else if (item.type === 'tool_call' && TO_PERSON.includes(item.tool)) return;
  else if (!['reasoning', 'todo_list', 'error'].includes(item.type)) run.outside.push(item.type);
}

// Its input count holds the tokens read from the cache and those written to it:
// https://developers.openai.com/api/docs/guides/prompt-caching
function usageOf(usage) {
  if (!usage) return undefined;
  const { input_tokens: input, cached_input_tokens: cached, cache_write_input_tokens: written = 0 } = usage;
  return { fresh: input - cached - written, cached, writes: { [CACHE_KEPT]: written }, output: usage.output_tokens };
}

// The requests, if they add up to what the run says it used. If not, the run's own figure stands,
// for a number of requests nobody knows.
function readLog(log, used, run) {
  const requests = [];
  for (const line of log.split('\n')) {
    if (!REQUEST.test(line)) continue;
    const value = (name) => new RegExp(` ${name}="?([^" ]+)`).exec(line)?.[1];
    run.version = value('app\\.version');
    run.model = value('model');
    requests.push({
      model: run.model,
      requests: 1,
      ...usageOf({
        input_tokens: Number(value('input_token_count')),
        cached_input_tokens: Number(value('cached_token_count')),
        cache_write_input_tokens: Number(value('cache_write_token_count')),
        output_tokens: Number(value('output_token_count')),
      }),
    });
  }
  if (requests.length > 0) run.turns = requests.length;
  // A run cut short was in the middle of a request that no line counts.
  if (!used) return;
  const agree = JSON.stringify(tokensOf(requests)) === JSON.stringify(tokensOf([used]));
  const models = new Set(requests.map(({ model }) => model));
  run.usage = agree ? requests : [{ model: models.size === 1 ? run.model : undefined, ...used }];
}

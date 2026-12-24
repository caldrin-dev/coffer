// Codex: how it is started with none of its owner's settings, and how its output is read.
import { existsSync, lstatSync, mkdirSync, symlinkSync } from 'node:fs';
import { join } from 'node:path';

import { isProblem, jsonLines, keep, lastText, noTokens } from './output.mjs';

const LOGIN = 'auth.json';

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
      env: { ...env, HOME: home, CODEX_HOME: codexHome, COFFER_EVAL_TOKEN: token, ...extra.env },
    };
  },

  // If Codex ever replaces the link by a file of its own, that file holds the only good login.
  keepsLogin(dir) {
    const login = join(dir, 'codex', LOGIN);
    return !existsSync(login) || lstatSync(login).isSymbolicLink();
  },

  read(text) {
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
    for (const event of jsonLines(text)) {
      if (event.type === 'item.completed') readItem(event.item, run);
      else if (event.type === 'turn.completed') {
        run.finished = true;
        readUsage(event.usage, run);
      } else if (event.type === 'turn.failed' || event.type === 'error') {
        run.problem = String(event.error?.message ?? event.message ?? event.type);
        if (/\blimit\b|\b429\b/i.test(run.problem)) run.limited = true;
      }
    }
    return run;
  },
};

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
  // `exec` runs a script that can only call the tools it was given, each its own item here.
  else if (item.type === 'tool_call' && ['exec', 'wait'].includes(item.tool)) return;
  else if (!['reasoning', 'todo_list', 'error'].includes(item.type)) run.outside.push(item.type);
}

// Its input count holds the cached ones.
function readUsage(usage, run) {
  if (!usage) return;
  run.tokens ??= noTokens();
  run.tokens.fresh += usage.input_tokens - (usage.cached_input_tokens ?? 0);
  run.tokens.cached += usage.cached_input_tokens ?? 0;
  run.tokens.output += usage.output_tokens;
}

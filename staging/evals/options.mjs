// The command line. Nothing in it names a server: the evals only talk to those they start.
import { parseArgs } from 'node:util';

import { CLIENTS } from './client/run.mjs';
import { TASKS } from './tasks/index.mjs';

export const USAGE = `scripts/staging.sh eval --check [--task <name>] [--idle-minutes <n>]
    prove the tasks and the checker with scripts, without a model
scripts/staging.sh eval --canary [--client claude|codex]
    prove that a client loads none of its owner's settings, without a model
scripts/staging.sh eval --client claude|codex --task <name>|all --runs <n> --max-runs <n> --max-minutes <n>
    [--model <model>]... [--max-tokens <n>]
    run real agents. --model may be repeated, and <client>:<model> compares both clients' at once.

Tasks: ${TASKS.map(({ name }) => name).join(', ')}`;

export class UsageError extends Error {}

function count(values, name, { optional = false } = {}) {
  const text = values[name];
  if (text === undefined && optional) return undefined;
  if (!/^[1-9]\d{0,9}$/.test(text ?? '')) throw new UsageError(`--${name} needs a whole number above 0`);
  return Number(text);
}

function tasksOf(names) {
  if (names.length === 0 || names.includes('all')) return TASKS;
  return [...new Set(names)].map((name) => {
    const task = TASKS.find((one) => one.name === name);
    if (!task) throw new UsageError(`no task is named ${name}`);
    return task;
  });
}

function agentsOf(client, models) {
  const known = (name) => {
    if (!Object.hasOwn(CLIENTS, name ?? '')) throw new UsageError('--client is claude or codex');
    return name;
  };
  if (models.length === 0) return [{ client: known(client), model: undefined }];
  return models.map((text) => {
    const [, prefix, model] = /^(?:(claude|codex):)?([\w.[\]-]+)$/.exec(text) ?? [];
    if (!model || model.startsWith('-')) throw new UsageError(`${text} isn't a model's name`);
    return { client: known(prefix ?? client), model };
  });
}

export function readOptions(args) {
  const { onlyOptions, ...options } = parse(args);
  return onlyOptions ? { mode: 'nothing' } : options;
}

function parse(args) {
  let values;
  try {
    ({ values } = parseArgs({
      args,
      options: {
        check: { type: 'boolean' },
        canary: { type: 'boolean' },
        client: { type: 'string' },
        model: { type: 'string', multiple: true, default: [] },
        task: { type: 'string', multiple: true, default: [] },
        runs: { type: 'string' },
        'max-runs': { type: 'string' },
        'max-minutes': { type: 'string' },
        'max-tokens': { type: 'string' },
        'idle-minutes': { type: 'string' },
        // staging.sh asks first whether the rest makes sense, before it builds an image.
        'only-options': { type: 'boolean' },
      },
    }));
  } catch (error) {
    throw new UsageError(error.message);
  }
  const onlyOptions = values['only-options'];
  if (values.check) {
    return {
      onlyOptions,
      mode: 'check',
      tasks: tasksOf(values.task),
      idleMinutes: count(values, 'idle-minutes', { optional: true }),
    };
  }
  if (values.canary) {
    const clients = values.client ? [agentsOf(values.client, [])[0].client] : Object.keys(CLIENTS);
    return { onlyOptions, mode: 'canary', clients };
  }
  if (values.task.length === 0) throw new UsageError('--task needs a task, or all');
  const options = {
    onlyOptions,
    mode: 'agents',
    tasks: tasksOf(values.task),
    agents: agentsOf(values.client, values.model),
    runs: count(values, 'runs'),
    maxRuns: count(values, 'max-runs'),
    maxMinutes: count(values, 'max-minutes'),
    maxTokens: count(values, 'max-tokens', { optional: true }),
  };
  options.planned = options.tasks.length * options.agents.length * options.runs;
  if (options.planned > options.maxRuns) {
    throw new UsageError(`that is ${options.planned} model runs, more than --max-runs ${options.maxRuns}`);
  }
  return options;
}

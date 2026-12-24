// Runs the evals. See CONTRIBUTING.md, "Agent evals".
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

import { Mcp } from '../e2e/support/mcp.mjs';
import { canary } from './canary.mjs';
import { check } from './check.mjs';
import { totalTokens } from './client/output.mjs';
import { CLIENTS, killClients, runClient } from './client/run.mjs';
import { judge } from './endstate.mjs';
import { readOptions, UsageError, USAGE } from './options.mjs';
import { agentName, outcomeOf, writeReport } from './report.mjs';
import { scorecard } from './scorecard.mjs';
import { scrub } from './scrub.mjs';
import { World } from './world.mjs';

// The longest one agent may take over one chore.
const RUN_LIMIT_MS = 6 * 60_000;
// The longest a call the agent left behind may go on in coffer.
const LAST_CALL_MS = 30_000;

let interrupted = false;
for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => {
    interrupted = true;
    killClients();
  });
}

// Says what each client loads, and whether that is nothing of its owner's.
async function proveIsolation(clients) {
  let good = true;
  for (const name of clients) {
    const { problems, plain, guidanceReachesModel, tools } = await canary(name);
    good &&= problems.length === 0;
    console.log(`${name}: ${problems.length === 0 ? "loads none of its owner's settings" : 'NOT ISOLATED'}`);
    console.log(`  started as anyone would, it loads ${plain.join(', ') || 'nothing planted'}`);
    console.log(`  coffer's own instructions ${guidanceReachesModel ? 'reach' : "DON'T reach"} the model`);
    console.log(`  tools the model is offered: ${tools.join(', ')}`);
    for (const problem of problems) console.log(`  - ${problem}`);
  }
  return good;
}

async function oneRun({ client, model }, task, limitMs) {
  const world = await World.open(task);
  try {
    const admin = new Mcp(world.server.base, world.seeded.adminToken);
    const writers = new Set(
      (await admin.tools()).filter((tool) => !tool.annotations?.readOnlyHint).map(({ name }) => name),
    );
    const done = await runClient(CLIENTS[client], {
      url: `${world.server.base}/mcp`,
      token: world.agentToken,
      prompt: task.prompt,
      model,
      limitMs,
    });
    if (!done.finished) {
      await new Promise((resolve) => {
        setTimeout(resolve, LAST_CALL_MS);
      });
    }
    const seen = await world.endState(task);
    const verdict = judge(task, seen, done.reply);
    // What the client says answered, beside what was asked for.
    const { stdout, stderr, model: answeredBy, ...rest } = done;
    const failure = done.problem ?? (done.finished ? undefined : stderr.slice(-400));
    const run = {
      ...rest,
      client,
      model,
      answeredBy,
      task: task.name,
      problem: done.timedOut ? 'it took too long' : failure,
      verdict,
      how: scorecard(task, done.calls, writers),
      seen,
    };
    run.outcome = outcomeOf(run);
    return { run, transcript: stdout, secrets: world.secrets };
  } finally {
    await world.close();
  }
}

async function runAgents(options) {
  const clients = [...new Set(options.agents.map(({ client }) => client))];
  if (!(await proveIsolation(clients))) return false;

  const { planned, runs: rounds, tasks, agents } = options;
  console.log(
    `\nAbout to make ${planned} model runs, one at a time: ${tasks.length} tasks x ${agents.length} models x ${rounds}, ` +
      `with ${agents.map(agentName).join(', ')}. They stop after ${options.maxMinutes} minutes` +
      `${options.maxTokens ? ` or ${options.maxTokens.toLocaleString('en-US')} tokens` : ''}.\n`,
  );
  const folder = join(import.meta.dirname, 'results', new Date().toISOString().replaceAll(/[:.]/g, '-'));
  mkdirSync(folder, { recursive: true, mode: 0o700 });
  const write = (name, text) => writeFileSync(join(folder, name), text, { mode: 0o600 });

  const deadline = Date.now() + options.maxMinutes * 60_000;
  const runs = [];
  const secrets = [];
  let used = 0;
  let stopped;
  const save = () => {
    write('results.json', scrub(JSON.stringify({ planned, stopped, used, runs }, null, 2), secrets));
    write('report.txt', scrub(writeReport({ tasks, runs, planned, stopped }), secrets));
  };
  const whyStop = () => {
    if (interrupted) return 'it was interrupted';
    if (runs.at(-1)?.limited) return `${runs.at(-1).client} reached a usage or rate limit`;
    if (Date.now() >= deadline) return `the ${options.maxMinutes} minutes are up`;
    if (options.maxTokens && used >= options.maxTokens) return 'the token limit is reached';
    return undefined;
  };

  // A batch is each task once with each model, so stopping early leaves a fair comparison.
  for (let batch = 1; batch <= rounds && !stopped; batch += 1) {
    for (const task of tasks) {
      for (const agent of agents) {
        stopped = whyStop();
        if (stopped) break;
        const number = runs.length + 1;
        const limitMs = Math.min(RUN_LIMIT_MS, deadline - Date.now());
        const { run, transcript, secrets: own } = await oneRun(agent, task, limitMs);
        secrets.push(...own);
        // A run cut short doesn't say what it used: count it as the dearest one so far.
        const known = runs.map(({ tokens }) => totalTokens(tokens) ?? 0);
        const tokens = totalTokens(run.tokens) ?? Math.max(0, ...known);
        used += tokens;
        runs.push({ number, batch, ...run });
        write(`run-${number}.jsonl`, scrub(transcript, secrets));
        save();
        console.log(
          `${number}/${planned} ${agentName(agent)}, ${task.name}: ${run.outcome}, ${run.how.calls} calls, ` +
            `${tokens.toLocaleString('en-US')} tokens, ${used.toLocaleString('en-US')} so far`,
        );
      }
      if (stopped) break;
    }
    console.log(`batch ${batch} of ${rounds} over: ${used.toLocaleString('en-US')} tokens used so far\n`);
  }
  if (runs.length === planned) stopped = undefined;
  if (runs.length > 0) {
    save();
    console.log(scrub(writeReport({ tasks, runs, planned, stopped }), secrets));
    console.log(`The replies, calls and transcripts are in ${folder}`);
  }
  return !stopped;
}

try {
  const options = readOptions(process.argv.slice(2));
  const modes = {
    nothing: () => true,
    check: () => check(options),
    canary: () => proveIsolation(options.clients),
    agents: () => runAgents(options),
  };
  const good = await modes[options.mode]();
  process.exitCode = good ? 0 : 1;
} catch (error) {
  console.error(error instanceof UsageError ? `${error.message}\n\n${USAGE}` : error);
  process.exitCode = error instanceof UsageError ? 2 : 1;
}

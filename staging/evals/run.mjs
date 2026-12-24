// Runs the evals. See CONTRIBUTING.md, "Agent evals".
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';

import { Mcp } from '../e2e/support/mcp.mjs';
import { canary } from './canary.mjs';
import { check } from './check.mjs';
import { tokensOf, totalTokens } from './client/output.mjs';
import { CLIENTS, killClients, runClient } from './client/run.mjs';
import { costOf } from './cost.mjs';
import { dollars, shown } from './effort.mjs';
import { judge } from './endstate.mjs';
import { readOptions, usedTokens, UsageError, USAGE, whyStop } from './options.mjs';
import { imageRanOn, sizeOfTools } from './ran-on.mjs';
import { checkReadings } from './readings.mjs';
import { agentName, blindReplies } from './replies.mjs';
import { whyNotCounted, writeReport } from './report.mjs';
import { scorecard } from './scorecard.mjs';
import { scrub } from './scrub.mjs';
import { TASKS } from './tasks/index.mjs';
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
    // The ids the client says it ran, beside the name asked for.
    const { stdout, stderr, model: started, ...rest } = done;
    const answered = (done.usage ?? []).map((one) => one.model).filter(Boolean);
    const run = {
      ...rest,
      client,
      model,
      ranAs: [...new Set(answered.length > 0 ? answered : [started].filter(Boolean))],
      tokens: tokensOf(done.usage),
      cost: costOf(done.usage),
      task: task.name,
      problem: done.problem ?? (done.finished ? undefined : stderr.slice(-400)),
      verdict: judge(task, seen),
      how: scorecard(task, done.calls, writers),
      seen,
    };
    run.notCounted = whyNotCounted(run);
    // Asked once all is judged, with the agent's own token.
    const tools = sizeOfTools(await new Mcp(world.server.base, world.agentToken).tools());
    return { run, transcript: stdout, secrets: world.secrets, tools };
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
  mkdirSync(join(folder, 'replies'), { recursive: true, mode: 0o700 });
  const write = (name, text) => writeFileSync(join(folder, name), text, { mode: 0o600 });

  const deadline = Date.now() + options.maxMinutes * 60_000;
  const ranOn = {
    image: imageRanOn(),
    clients: Object.fromEntries(clients.map((name) => [name, null])),
    tools: {},
    from: new Date().toISOString(),
  };
  const runs = [];
  const secrets = [];
  let stopped;
  let report;
  const save = () => {
    ranOn.to = new Date().toISOString();
    const { files, key } = blindReplies(tasks, runs);
    report = scrub(writeReport({ tasks, runs, planned, stopped, ranOn, key }), secrets);
    write('results.json', scrub(JSON.stringify({ planned, stopped, ranOn, runs }, null, 2), secrets));
    write('report.txt', report);
    write('replies-key.json', JSON.stringify(key, null, 2));
    for (const [name, text] of Object.entries(files)) write(join('replies', name), scrub(text, secrets));
  };

  // A batch is each task once with each model, so stopping early leaves a fair comparison.
  for (let batch = 1; batch <= rounds && !stopped; batch += 1) {
    for (const task of tasks) {
      for (const agent of agents) {
        stopped = whyStop(options, runs, { interrupted, timeUp: Date.now() >= deadline });
        if (stopped) break;
        const number = runs.length + 1;
        const limitMs = Math.min(RUN_LIMIT_MS, deadline - Date.now());
        const { run, transcript, secrets: own, tools } = await oneRun(agent, task, limitMs);
        secrets.push(...own);
        ranOn.tools[task.name] = tools;
        ranOn.clients[agent.client] ??= run.version;
        runs.push({ number, batch, ...run });
        write(`run-${number}.jsonl`, scrub(transcript, secrets));
        save();
        console.log(
          `${number}/${planned} ${agentName(agent)}, ${task.name}: ${run.notCounted ? 'not counted' : run.verdict.result}, ` +
            `${shown(run.turns)} turns, ${run.how.calls} calls, ${shown(totalTokens(run.tokens))} tokens, about ${dollars(run.cost)}; ` +
            `${shown(usedTokens(runs))} tokens so far`,
        );
      }
      if (stopped) break;
    }
    if (!stopped) console.log(`batch ${batch} of ${rounds} over: ${shown(usedTokens(runs))} tokens used so far\n`);
  }
  if (runs.length === planned) stopped = undefined;
  if (runs.length > 0) {
    save();
    console.log(report);
    console.log(`The replies, calls and transcripts are in ${folder}`);
  }
  return !stopped;
}

function readJson(path) {
  try {
    return JSON.parse(readFileSync(path, 'utf8'));
  } catch (error) {
    throw new UsageError(`${path} can't be read: ${error.message}`);
  }
}

// The report of runs made before, with what the readers said. It starts nothing.
function reportAgain({ folder, readings }) {
  const key = readJson(join(folder, 'replies-key.json'));
  const readers = readings.map((path) => checkReadings(readJson(path), basename(path), key));
  const report = scrub(writeReport({ tasks: TASKS, ...readJson(join(folder, 'results.json')), key, readers }));
  writeFileSync(join(folder, 'report.txt'), report, { mode: 0o600 });
  console.log(report);
  return true;
}

try {
  const options = readOptions(process.argv.slice(2));
  const modes = {
    nothing: () => true,
    check: () => check(options),
    canary: () => proveIsolation(options.clients),
    agents: () => runAgents(options),
    report: () => reportAgain(options),
  };
  const good = await modes[options.mode]();
  process.exitCode = good ? 0 : 1;
} catch (error) {
  console.error(error instanceof UsageError ? `${error.message}\n\n${USAGE}` : error);
  process.exitCode = error instanceof UsageError ? 2 : 1;
}

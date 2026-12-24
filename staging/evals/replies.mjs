// Every run's last words, a file for each chore, for a person to read without knowing which model
// wrote what. The key that says so is a file of its own.
import { createHash, randomUUID } from 'node:crypto';

import { agentName } from './report.mjs';

const NAMES =
  /\b(?:claude(?:[- ](?:opus|sonnet|haiku|fable))?(?:[- ]\d[\w.-]*)?|anthropic|opus|sonnet|haiku|chatgpt|openai|codex|gpt[- ]?\d[\w.]*(?:[- ](?:sol|luna|terra|astra))?)\b/gi;

// The order must not tell either: runs are made in the same order of models every time.
const salt = randomUUID();
const place = ({ task, number }) => createHash('sha256').update(`${salt} ${task} ${number}`).digest('hex');

function hideNames(reply, runs) {
  const own = runs.flatMap(({ model, ranAs = [] }) => [model, ...ranAs]).filter(Boolean);
  let hidden = reply;
  for (const name of own.sort((a, b) => b.length - a.length)) hidden = hidden.replaceAll(name, '[a model]');
  return hidden.replaceAll(NAMES, '[a model]');
}

export function blindReplies(tasks, runs) {
  const files = {};
  const key = {};
  // Those code couldn't settle, for the report to list first.
  const toRead = [];
  for (const task of tasks) {
    const own = runs.filter((run) => run.task === task.name);
    if (own.length === 0) continue;
    const order = own.map((run) => [place(run), run]).sort(([a], [b]) => (a < b ? -1 : 1));
    const parts = order.map(([, run], index) => {
      const label = `Reply ${index + 1}`;
      const reply = hideNames(run.reply, runs).trim();
      key[task.name] = { ...key[task.name], [label]: { run: run.number, agent: agentName(run), ranAs: run.ranAs } };
      if (run.outcome === 'to read') {
        toRead.push({ task: task.name, label, because: run.verdict.reply.because, reply });
      }
      return `===== ${label} =====\n\n${reply || '(nothing)'}\n`;
    });
    files[`${task.name}.txt`] = `${task.title}\n\nThey were asked: ${task.prompt}\n\n${parts.join('\n')}`;
  }
  return { files, key, toRead };
}

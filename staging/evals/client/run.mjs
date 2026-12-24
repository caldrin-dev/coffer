// Runs a client once, in a directory of its own, within a time limit.
import { spawn } from 'node:child_process';
import { closeSync, mkdtempSync, openSync, readSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';

import { claude } from './claude.mjs';
import { codex } from './codex.mjs';

export const CLIENTS = { claude, codex };

const OUTPUT_LIMIT = 64 * 1024 * 1024;
const LOG_LIMIT = 8 * 1024 * 1024;

// The first program of this name on the path that isn't a shell script: someone's wrapper around
// their client may add settings of its own.
function program(name) {
  for (const dir of process.env.PATH.split(delimiter)) {
    const path = join(dir, name);
    const start = Buffer.alloc(64);
    let file;
    try {
      file = openSync(path, 'r');
      readSync(file, start);
    } catch {
      continue;
    } finally {
      if (file !== undefined) closeSync(file);
    }
    if (!/^#!.*\b(ba|z|da)?sh\b/.test(start.toString())) return path;
  }
  throw new Error(`${name} isn't installed`);
}

// The children running now, so that stopping the runner stops them.
const running = new Set();
export function killClients() {
  for (const child of running) kill(child);
}

// Its whole group: a client starts processes of its own.
function kill(child) {
  try {
    process.kill(-child.pid, 'SIGKILL');
  } catch {
    // Already gone.
  }
}

function execute({ command, args, cwd, env, input }, limitMs) {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const child = spawn(program(command), args, { cwd, env, detached: true });
    running.add(child);
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      kill(child);
    }, limitMs);
    child.stdout.setEncoding('utf8').on('data', (chunk) => {
      stdout += chunk;
      if (stdout.length > OUTPUT_LIMIT) kill(child);
    });
    child.stderr.setEncoding('utf8').on('data', (chunk) => {
      stderr = (stderr + chunk).slice(-LOG_LIMIT);
    });
    child.stdin.on('error', () => {});
    child.stdin.end(input);
    child.on('error', (error) => {
      clearTimeout(timer);
      running.delete(child);
      reject(error);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      running.delete(child);
      kill(child);
      resolve({ stdout, stderr, code, timedOut, seconds: (Date.now() - started) / 1000 });
    });
  });
}

// `personal` is where the client's owner keeps their settings, a made-up place for the canary.
export async function runClient(client, { personal, limitMs, ...how }) {
  // A client tells its model this path, so it doesn't say that this is a test.
  const dir = mkdtempSync(join(tmpdir(), 'home-'));
  let safe = true;
  try {
    const env = personal ?? client.personal(process.env);
    const done = await execute(client.start({ ...how, dir, env }), limitMs);
    safe = client.keepsLogin?.(dir) ?? true;
    if (!safe) {
      throw new Error(`${client.name} replaced the link to its login: the new login is in ${dir}`);
    }
    const { stderr } = done;
    return { ...done, stderr: client.errors?.(stderr) ?? stderr, ...client.read(done.stdout, stderr) };
  } finally {
    if (safe) rmSync(dir, { recursive: true, force: true });
  }
}

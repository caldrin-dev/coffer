// One throwaway server: its own copy of a template, on its own port.
import { execFile as execFileCallback } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { promisify } from 'node:util';

import { PageSession } from '../../seed/client.mjs';

const execFile = promisify(execFileCallback);
const root = new URL('../../../', import.meta.url);

export const STAGING = new URL('scripts/staging.sh', root).pathname;

const FIXTURE = JSON.parse(
  readFileSync(new URL('staging/fixtures/passkeys.json', root), 'utf8'),
);

export const member = (username) => FIXTURE.members.find((one) => one.username === username);

export class Server {
  constructor(port, day) {
    this.port = port;
    this.day = day;
    this.base = `http://localhost:${port}`;
    this.seeded =
      day &&
      JSON.parse(
        readFileSync(new URL(`staging/.state/templates/${day}/fixture.json`, root), 'utf8'),
      );
  }

  // With no day, the server holds nothing: no template, and no admin yet.
  // `small` limits it to the smallest machine coffer is meant for.
  static async start(port, day, { small = false } = {}) {
    const command = day ? [small ? 'start-small' : 'start', String(port), day] : ['start-empty', String(port)];
    await execFile(STAGING, command, { timeout: 60_000 });
    return new Server(port, day);
  }

  // The first admin's setup link, as an operator gets it.
  async setupLink() {
    const { stdout } = await execFile('docker', [
      'exec',
      `coffer-staging-${this.port}`,
      '/coffer',
      'bootstrap-link',
    ], { timeout: 30_000 });
    return stdout.trim();
  }

  // A session signed in with a member's passkey.
  async signIn(username) {
    const pages = new PageSession(this.base, this.base);
    await pages.login(member(username));
    return pages;
  }

  async logs() {
    const { stdout, stderr } = await execFile('docker', ['logs', `coffer-staging-${this.port}`], {
      maxBuffer: 16 * 1024 * 1024,
      timeout: 30_000,
    });
    return stdout + stderr;
  }

  // Stops the server and answers what only its end tells: its last numbers, in the log, and the
  // most memory it held. Its container stays until `stop`.
  async stopForNumbers() {
    const name = `coffer-staging-${this.port}`;
    const docker = async (...args) => (await execFile('docker', args, { timeout: 60_000 })).stdout.trim();
    // coffer's image has no shell, so another container looks at its process.
    const node = await docker('inspect', '--format', '{{.Config.Image}}', 'coffer-staging-mock-1');
    const status = await docker(
      'run', '--rm', '--network', 'none', '--pid', `container:${name}`, node, 'cat', '/proc/1/status',
    );
    const limits = await docker('inspect', '--format', '{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}}', name);
    const [cpus, memory] = limits.split(' ').map(Number);
    await docker('stop', '--time', '30', name);
    return {
      logs: await this.logs(),
      peakMemoryKb: Number(/VmHWM:\s+(\d+) kB/.exec(status)[1]),
      machine: `${cpus / 1e9} processor, ${memory / 2 ** 20} MiB of memory`,
    };
  }

  stop() {
    return execFile(STAGING, ['stop', String(this.port)], { timeout: 60_000 });
  }
}

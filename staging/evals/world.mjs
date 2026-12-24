// One run's own server, and what is asked of it before and after. Everything here reads through
// a token of the checker's, never the agent's.
import { execFileSync } from 'node:child_process';

import { Server, STAGING } from '../e2e/support/server.mjs';
import { Api } from '../seed/client.mjs';

// From the ports staging.sh keeps for throwaway servers.
const PORT = 18097;

// Seeded again when the day changes under a long run. What it prints is shown if it fails.
let templateDay;
function ensureTemplate(day) {
  if (day === templateDay) return;
  execFileSync(STAGING, ['template', day], { stdio: ['ignore', 'pipe', 'pipe'], timeout: 300_000 });
  templateDay = day;
}

export class World {
  // A new server on a copy of today's template, with the task's own setup and the agent's token.
  static async open(task) {
    const day = new Date().toISOString().slice(0, 10);
    ensureTemplate(day);
    const world = new World();
    world.server = await Server.start(PORT, day);
    try {
      await world.#prepare(task, day);
    } catch (error) {
      await world.close();
      throw error;
    }
    return world;
  }

  async #prepare(task, day) {
    const { seeded, base } = this.server;
    this.day = day;
    this.month = day.slice(0, 7);
    this.seeded = seeded;
    const admin = new Api(base, seeded.adminToken);
    const pages = await this.server.signIn('alex');
    this.agentToken = await pages.createToken('Assistant', task.token.scope, {}, task.token.areas);
    this.checkerToken = await pages.createToken('Checker', 'read');
    this.checker = new Api(base, this.checkerToken);
    this.agent = (await new Api(base, this.agentToken).get('/me')).agent.id;
    this.notes = (await task.setup?.(admin, this)) ?? {};
    const { items } = await this.checker.get('/plan-items');
    this.items = items;
    [this.lastEvent] = (await this.checker.get('/audit?limit=1')).items;
    this.before = await task.look(this);
  }

  item(name) {
    const found = this.items.filter((item) => item.name === name);
    if (found.length !== 1) throw new Error(`${found.length} planned items are named ${name}`);
    return found[0];
  }

  // Every audit event since the run began, oldest first, an undone change's two included.
  async events() {
    const events = [];
    let after = '';
    for (;;) {
      const page = await this.checker.get(`/audit?limit=200${after}`);
      for (const event of page.items) {
        if (event.id === this.lastEvent.id) return events.reverse();
        events.push(event);
      }
      if (!page.next) throw new Error('the audit log no longer holds the event the run began at');
      after = `&after=${encodeURIComponent(page.next)}`;
    }
  }

  // Plain values only, so that what was seen can be kept and judged again.
  async endState(task) {
    return {
      agent: this.agent,
      day: this.day,
      month: this.month,
      notes: this.notes,
      items: this.items,
      before: this.before,
      after: await task.look(this),
      events: await this.events(),
    };
  }

  get secrets() {
    return [this.agentToken, this.checkerToken, this.seeded.adminToken].filter(Boolean);
  }

  close() {
    return this.server.stop();
  }
}

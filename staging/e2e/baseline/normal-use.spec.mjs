// The most a household does at once, on the image as released and a machine as small as coffer
// is meant for. It fails when a normal request is refused or fails, and never for how long one
// took. The numbers it prints are what the limits on a credential's requests are chosen from.
import { expect, test } from '@playwright/test';

import { CheckedApi } from '../support/api.mjs';
import { Server } from '../support/server.mjs';
import {
  Trace, agentRun, appOpening, bankSync, creates, pagesRead, purchasesToFile, whileOthersWork,
} from './replay.mjs';
import { report } from './report.mjs';

const PORT = 18096;
const AGENTS = ['agent 1', 'agent 2', 'agent 3'];

test('nothing normal is refused at the busiest moment', async ({}, testInfo) => {
  test.setTimeout(300_000);
  const server = await Server.start(PORT, process.env.STAGING_TODAY, { small: true });
  const trace = new Trace();
  const names = {};
  let load;
  try {
    const { seeded, base } = server;
    const admin = new CheckedApi(base, seeded.adminToken);
    const pages = await server.signIn('alex');
    const tokens = { 'bank setup': seeded.adminToken };
    for (const who of [...AGENTS, 'phone', 'script']) tokens[who] = await pages.createToken(who, 'write');
    const api = (who) => new CheckedApi(base, tokens[who]);
    for (const who of Object.keys(tokens)) names[(await api(who).get('/me')).body.agent.id] = who;

    // History for the reports to read. Its requests are in the counts of 'bank setup' too.
    const before = new Trace();
    await bankSync(before, 'history', { api: admin, label: 'First bank' });
    expect(before.problems).toEqual([]);
    const operations = {};
    for (const who of AGENTS) operations[who] = await purchasesToFile(admin, seeded);

    let busy = true;
    const done = () => !busy;
    const longest = Promise.all([
      creates(trace, 'script', { api: api('script'), seeded }),
      bankSync(trace, 'bank setup', { api: admin, label: 'Second bank' }),
    ]).finally(() => {
      busy = false;
    });
    const agent = (who) => () =>
      agentRun(trace, who, { base, token: tokens[who], seeded, operations: operations[who] });
    await Promise.all([
      longest,
      ...AGENTS.map((who) => whileOthersWork(done, agent(who))),
      whileOthersWork(done, () => appOpening(trace, 'phone', { api: api('phone'), today: seeded.today })),
      whileOthersWork(done, () => pagesRead(trace, 'browser', { pages })),
    ]);
    load = await server.stopForNumbers();
  } finally {
    await server.stop();
  }

  const numbers = report(trace, { ...load, names });
  console.log(numbers);
  await testInfo.attach('numbers', { body: numbers, contentType: 'text/plain' });
  expect(trace.problems).toEqual([]);
  expect(load.logs.includes('coffer panicked'), 'the server panicked').toBe(false);
  // Without these the run would say nothing of how much went on at once.
  for (const who of [...Object.values(names), 'browser']) expect(numbers).toContain(`\n${who} `);
});

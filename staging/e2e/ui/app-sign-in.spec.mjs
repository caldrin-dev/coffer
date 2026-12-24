// The page the phone app opens: a browser runs its script up to the app's own address, which no
// program here answers, so the test takes what the app would be told from where the page goes.
import { createHash, randomBytes } from 'node:crypto';

import { CheckedApi } from '../support/api.mjs';
import { eventually, expect, signInSeeded, test } from '../support/browser.mjs';

const CALLBACK = 'dev.caldrin.coffer:/signed-in?';

test.use({ expectedConsole: ["Failed to launch 'dev.caldrin.coffer:"] });

test('the page signs the phone app in with a passkey and hands it the code', async ({
  page,
  server,
  authenticator,
}) => {
  // Loads the seed's passkey. The browser session it starts must change nothing below.
  await signInSeeded(page, server, authenticator, 'alex');
  const cookies = await page.context().cookies();
  const visited = [];
  await authenticator.session.send('Page.enable');
  authenticator.session.on('Page.frameRequestedNavigation', ({ url }) => visited.push(url));

  const verifier = randomBytes(32).toString('base64url');
  const state = randomBytes(32).toString('base64url');
  const asked = new URLSearchParams({
    challenge: createHash('sha256').update(verifier).digest('base64url'),
    state,
    device: "Alex's <b>phone</b>",
  });
  // As the system's sheet does it: the header goes with the page's own request, not its script's.
  await page.setExtraHTTPHeaders({ 'X-Coffer-App': '1' });
  await page.goto(`${server.base}/app/sign-in?${asked}`);
  await page.setExtraHTTPHeaders({});
  await expect(page.getByText("Alex's <b>phone</b>")).toBeVisible();
  await page.getByLabel('Username').fill('alex');
  await page.getByRole('button', { name: 'Sign the app in with a passkey' }).click();

  const address = await eventually(
    'the page to go to the app',
    () => visited.find((url) => url.startsWith(CALLBACK)),
    { seconds: 15 },
  );
  await expect(page.getByRole('status')).toHaveText('Signed in. Going back to the app…');
  const told = new URL(address).searchParams;
  expect([...told.keys()]).toEqual(['code', 'state', 'iss']);
  expect(told.get('state') === state, 'the state comes back').toBe(true);
  expect(told.get('iss')).toBe(server.base);
  expect(await page.context().cookies()).toEqual(cookies);

  const answer = { code: told.get('code'), verifier };
  const made = await new CheckedApi(server.base).post('/app-sessions', answer);
  expect(made.status).toBe(201);
  const app = new CheckedApi(server.base, made.body.token);
  const { status, body } = await app.get('/app-sessions/current');
  expect(status).toBe(200);
  expect(body.member.username).toBe('alex');
  expect(body.label).toBe("Alex's <b>phone</b>");
  const logs = await server.logs();
  expect(logs.includes(answer.code), 'the code reached the log').toBe(false);
});

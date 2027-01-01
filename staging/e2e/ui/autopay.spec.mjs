// How bills are paid, said on the pages of a phone: on autopay and from which card, corrected, taken
// back, a change that waits cancelled, and all of a card's bills moved to another account.
import { addDays, addMonths } from '../../seed/household.mjs';
import { expect, signInSeeded, test } from '../support/browser.mjs';

const CARD = 'Bramblewood Card';
const ACCOUNT = 'Everyday Current';
const OUTSIDE = "A card that isn't in coffer";
// Two of the seed's monthly bills, due on the day it is dated from, and no payment of theirs says
// how they are paid.
const MUSIC = 'Music subscription';
const CAR_LOAN = 'Car loan payment';

test.use({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });

const inWords = (iso) =>
  new Date(`${iso}T00:00:00Z`).toLocaleDateString('en-GB', {
    day: 'numeric',
    month: 'long',
    year: 'numeric',
    timeZone: 'UTC',
  });

const firstOfMonth = (iso) => `${iso.slice(0, 8)}01`;

// The card of a page under that heading.
const under = (page, heading) =>
  page.locator('section').filter({ has: page.getByRole('heading', { name: heading, exact: true }) });

const linkTo = (within, name) => within.getByRole('link', { name, exact: true });

async function openPlan(page, server) {
  await page.goto(`${server.base}/plan`);
  await expect(page.getByRole('heading', { name: 'Plan', level: 1 })).toBeVisible();
}

// Opens a bill of which nobody said anything yet, from the plan's list.
async function openUnsaid(page, server, bill) {
  await openPlan(page, server);
  await linkTo(under(page, 'Nobody said how these are paid'), bill).click();
  await expect(page.getByRole('heading', { name: bill, level: 1 })).toBeVisible();
}

// Fills in the form of the bill that is open, leaving the rest as it stands, and waits for the
// answer the page then gives.
async function say(page, { autopay, paidFrom, otherCard, from }, answer) {
  const form = page.locator('form', {
    has: page.getByRole('button', { name: 'Save how it is paid' }),
  });
  if (autopay) await form.getByLabel('Is it on autopay?').selectOption({ label: autopay });
  if (paidFrom) {
    await form.getByLabel('Paid from', { exact: true }).selectOption({ label: paidFrom });
  }
  if (otherCard) {
    await form.getByLabel("If the card isn't in coffer, its name").fill(otherCard);
  }
  if (from) await form.getByLabel('From which day').fill(from);
  await form.getByRole('button', { name: 'Save how it is paid' }).click();
  await expect(under(page, 'How it is paid').getByText(answer, { exact: true })).toBeVisible();
}

async function putOnCard(page, server, bill) {
  await openUnsaid(page, server, bill);
  await say(
    page,
    { autopay: 'Yes, it is taken by itself', paidFrom: CARD },
    `Autopay, from ${CARD}`,
  );
}

async function openAccount(page, server, name) {
  await page.goto(`${server.base}/accounts`);
  await linkTo(page, name).click();
  await expect(page.getByRole('heading', { name, level: 1 })).toBeVisible();
}

// What the form that moves an account's two bills holds, as a person finds it.
function moveForm(page) {
  const card = under(page, 'Move its bills to another account');
  return {
    card,
    to: card.getByLabel('These 2 bills will be paid from'),
    from: card.getByLabel('From which day'),
    send: card.getByRole('button', { name: 'Move these 2 bills' }),
  };
}

// What the API says of both bills: who pays each of their dates, by day.
async function paidFrom(api) {
  const { status, body } = await api.get('/bills?limit=200');
  expect(status).toBe(200);
  expect(body.next).toBeNull();
  const ofBill = (name) => {
    const { item: id } = body.plan_items.find((one) => one.name === name);
    const bills = body.items.filter(({ item }) => item === id);
    expect(bills, name).not.toHaveLength(0);
    return bills.map((bill) => [bill.due_on, bill.paid_from?.account?.name ?? null]);
  };
  return { [MUSIC]: ofBill(MUSIC), [CAR_LOAN]: ofBill(CAR_LOAN) };
}

// Every date of both bills, the first being today's, is the card's before `day` and the account's
// from then on.
async function expectMoved(api, day) {
  for (const [bill, dates] of Object.entries(await paidFrom(api))) {
    expect(dates, bill).toEqual(dates.map(([on]) => [on, on < day ? CARD : ACCOUNT]));
    // The day itself is a bill's, so a move that began a day off would show.
    expect(dates.map(([on]) => on), bill).toContain(day);
  }
}

test('a person says how a bill is paid, corrects it and takes it back', async ({
  page,
  server,
  authenticator,
}) => {
  await signInSeeded(page, server, authenticator, 'sam');
  await putOnCard(page, server, MUSIC);

  await openPlan(page, server);
  const unsaid = under(page, 'Nobody said how these are paid');
  const onAutopay = under(page, 'On autopay');
  await expect(linkTo(unsaid, CAR_LOAN)).toBeVisible();
  await expect(linkTo(unsaid, MUSIC)).toHaveCount(0);
  await expect(onAutopay).toContainText(`1 bill, 15.00 EUR a month: ${MUSIC}`);
  await expect(linkTo(onAutopay, MUSIC)).toBeHidden();
  await onAutopay.getByRole('heading', { name: 'On autopay' }).click();
  await expect(onAutopay.getByRole('listitem')).toContainText(CARD);
  await linkTo(onAutopay, MUSIC).click();

  await say(
    page,
    { paidFrom: OUTSIDE, otherCard: 'Harbour card' },
    'Autopay, from Harbour card, not in coffer',
  );

  await say(page, { autopay: 'Not known', paidFrom: 'Not known' }, 'Not known');
  await openPlan(page, server);
  await expect(linkTo(unsaid, MUSIC)).toBeVisible();
  await expect(onAutopay).toHaveCount(0);
});

test('a change that waits is cancelled with its button', async ({ page, server, authenticator }) => {
  const day = firstOfMonth(addMonths(server.day, 1));
  const waits = `${MUSIC} goes to ${ACCOUNT} on ${inWords(day)}.`;
  await signInSeeded(page, server, authenticator, 'sam');
  await putOnCard(page, server, MUSIC);

  await say(page, { paidFrom: ACCOUNT, from: day }, `Autopay, from ${CARD}`);
  const card = under(page, 'How it is paid');
  await expect(card).toContainText(`From ${inWords(day)}: ${ACCOUNT}`);
  await openPlan(page, server);
  await expect(page.getByText(waits)).toBeVisible();

  await page.goBack();
  await card.getByRole('button', { name: 'Cancel this change' }).click();

  await expect(card.getByRole('button', { name: 'Cancel this change' })).toHaveCount(0);
  await expect(card.getByText(`Autopay, from ${CARD}`, { exact: true })).toBeVisible();
  await expect(card).not.toContainText(ACCOUNT);
  await openPlan(page, server);
  await expect(under(page, 'On autopay')).toContainText(MUSIC);
  await expect(page.getByText(waits)).toHaveCount(0);
});

test("a card's bills move to another account from a day to come", async ({
  page,
  server,
  api,
  authenticator,
}) => {
  // The day of both bills next month.
  const day = addMonths(server.day, 1);
  await signInSeeded(page, server, authenticator, 'sam');
  await putOnCard(page, server, MUSIC);
  await putOnCard(page, server, CAR_LOAN);

  await openAccount(page, server, CARD);
  const { card, to, from, send } = moveForm(page);
  await expect(card).toContainText(/These move: .*(Music|Car loan).* and .*(Music|Car loan)/);
  await to.selectOption({ label: ACCOUNT });
  await from.fill(day);
  await send.click();

  // The account that pays them from that day on has both, and the card says where each goes.
  await expect(page.getByRole('heading', { name: ACCOUNT, level: 1 })).toBeVisible();
  for (const account of [ACCOUNT, CARD]) {
    await openAccount(page, server, account);
    const rows = under(page, 'Bills it pays').getByRole('listitem');
    await expect(rows).toHaveCount(2);
    for (const bill of [MUSIC, CAR_LOAN]) {
      const row = rows.filter({ has: linkTo(page, bill) });
      await expect(row).toContainText(`From ${inWords(day)}: ${ACCOUNT}`);
    }
  }
  await expectMoved(api, day);
});

test.describe('a move that takes dates nobody saw paid', () => {
  // The browser says on the console that the page came back with a refusal.
  test.use({ expectedConsole: ['status of 409'] });

  test('names them first, then leaves the card without bills', async ({
    page,
    server,
    api,
    authenticator,
  }) => {
    await signInSeeded(page, server, authenticator, 'sam');
    await putOnCard(page, server, MUSIC);
    await putOnCard(page, server, CAR_LOAN);
    const before = await paidFrom(api);

    await openAccount(page, server, CARD);
    const { card, to, from, send } = moveForm(page);
    // Both bills are due today, and the form was drawn for next month.
    await expect(from).toHaveValue(firstOfMonth(addMonths(server.day, 1)));
    await expect(card).not.toContainText('No payment was seen yet');
    await to.selectOption({ label: ACCOUNT });
    await from.fill(server.day);
    await send.click();

    await expect(card).toContainText('Not moved yet.');
    const unseen = card.getByText('No payment was seen yet for');
    await expect(unseen).toContainText(MUSIC);
    await expect(unseen).toContainText(CAR_LOAN);
    await expect(to.locator('option:checked')).toHaveText(ACCOUNT);
    await expect(from).toHaveValue(server.day);
    expect(await paidFrom(api)).toEqual(before);
    await send.click();

    await expect(page.getByRole('heading', { name: ACCOUNT, level: 1 })).toBeVisible();
    const paid = under(page, 'Bills it pays');
    await expect(linkTo(paid, MUSIC)).toBeVisible();
    await expect(linkTo(paid, CAR_LOAN)).toBeVisible();
    await openAccount(page, server, CARD);
    await expect(linkTo(page, MUSIC)).toHaveCount(0);
    await expect(linkTo(page, CAR_LOAN)).toHaveCount(0);
    await expect(moveForm(page).card).toHaveCount(0);
    await expectMoved(api, server.day);
  });
});

test.describe('a move refused', () => {
  // The browser says on the console that the page came back with a refusal.
  test.use({ expectedConsole: ['status of 422'] });

  test('for a day out of reach changes nothing', async ({ page, server, api, authenticator }) => {
    const lastDay = addDays(firstOfMonth(addMonths(server.day, 2)), -1);
    const tooFar = addDays(lastDay, 1);
    await signInSeeded(page, server, authenticator, 'sam');
    await putOnCard(page, server, MUSIC);
    await putOnCard(page, server, CAR_LOAN);
    const before = await paidFrom(api);

    await openAccount(page, server, CARD);
    const { card, to, from, send } = moveForm(page);
    await expect(from).toHaveAttribute('max', lastDay);
    await to.selectOption({ label: ACCOUNT });
    await from.fill(tooFar);
    // The browser refuses that day by itself, and is told not to, so that the server has to.
    await send.click();
    expect(await from.evaluate((field) => field.validity.rangeOverflow)).toBe(true);
    await expect(card).not.toContainText('Not moved');
    await card.locator('form').evaluate((form) => {
      form.noValidate = true;
    });
    await send.click();

    await expect(card).toContainText('Not moved. That day is too early or too late.');
    await expect(from).toHaveValue(tooFar);
    await expect(from).toHaveAttribute('aria-invalid', 'true');
    expect(await paidFrom(api)).toEqual(before);
    await openAccount(page, server, ACCOUNT);
    await expect(under(page, 'Bills it pays')).toHaveCount(0);
    await openAccount(page, server, CARD);
    await expect(under(page, 'Bills it pays').getByRole('listitem')).toHaveCount(2);
  });
});

// The SimpleFin bridge. A setup token is the base64 of a claim URL, whose path
// picks the scenario and a one-time name: /claim/<scenario>/<name>, with an optional
// /<day> the bridge's answers are dated from when that day has passed. Claiming it
// answers an access URL whose user holds these, so every later fetch through that
// connection behaves that way.

export const SIMPLEFIN_HOSTS = ['bridge.simplefin.org', 'beta-bridge.simplefin.org'];

const PASSWORD = 'made-up-staging-password';
const CLAIM_PATH = /^\/claim\/([a-z-]+)\/([\w-]+)(?:\/(\d{4}-\d{2}-\d{2}))?$/;
const ACCOUNTS_PATH = '/simplefin/accounts';
const DAY_SECONDS = 86_400;
const HISTORY_DAYS = 60;
const SCENARIOS = ['healthy', 'busy', 'outage', 'cut-off', 'bad-json', 'revoked', 'rate-limited', 'few'];

// A claim works once, as on the real bridge.
const claimed = new Set();

function claim(request, response, path) {
  const match = CLAIM_PATH.exec(path);
  const [scenario, name, day] = match ? match.slice(1) : [];
  if (request.method !== 'POST' || !SCENARIOS.includes(scenario) || claimed.has(name)) {
    response.writeHead(403).end();
    return;
  }
  claimed.add(name);
  const host = request.headers.host;
  response.writeHead(200, { 'content-type': 'text/plain' });
  const user = day ? `${scenario}_${day}` : scenario;
  response.end(`https://${user}:${PASSWORD}@${host}/simplefin`);
}

// A purchase every five days. An id comes from its day, so syncing again on a
// later day adds the new ones and repeats none.
function cardTransactions(nowSeconds, startSeconds) {
  const today = Math.floor(nowSeconds / DAY_SECONDS);
  const transactions = [];
  for (let day = today - HISTORY_DAYS; day <= today; day += 1) {
    const posted = day * DAY_SECONDS;
    if (day % 5 === 0 && posted >= startSeconds) {
      transactions.push({
        id: `card-${day}`,
        posted,
        amount: `-${20 + (day % 7) * 5}.50`,
        description: `CORNER GROCER ${day % 3}`,
        payee: 'Corner Grocer',
      });
    }
  }
  return transactions;
}

// 25 purchases a day, up to 90 days back: a card a whole family pays with.
function busyCard(nowSeconds, startSeconds) {
  const today = Math.floor(nowSeconds / DAY_SECONDS);
  const first = Math.max(Math.ceil(startSeconds / DAY_SECONDS), today - 90);
  const transactions = [];
  for (let day = first; day <= today; day += 1) {
    for (let number = 0; number < 25; number += 1) {
      transactions.push({
        id: `busy-${day}-${number}`,
        posted: day * DAY_SECONDS,
        amount: `-${5 + number * 3}.${10 + (day % 80)}`,
        description: `CORNER SHOP ${number}`,
        payee: `Corner Shop ${number}`,
      });
    }
  }
  return transactions;
}

// Another bank's card, with a few purchases in as many shops. The evals enter two alike by hand.
function cardOfAFew(nowSeconds) {
  const today = Math.floor(nowSeconds / DAY_SECONDS);
  const purchases = [
    [3, '-88.60', 'PINEWHISTLE HARDWARE 0231'],
    [3, '-81.40', 'FERNHILL MARKET 118'],
    [15, '-43.15', 'FERNHILL MARKET 118'],
    [24, '-37.90', 'THE COPPER KETTLE'],
  ];
  return {
    errors: [],
    accounts: [
      {
        org: { name: 'Thornwick Bank', 'sfin-url': 'https://bridge.simplefin.org/simplefin' },
        id: 'thornwick-card',
        name: 'Thornwick Card',
        currency: 'EUR',
        balance: '-251.05',
        'balance-date': nowSeconds,
        transactions: purchases.map(([back, amount, description]) => ({
          id: `few-${today - back}-${amount.replaceAll(/\D/g, '')}`,
          posted: (today - back) * DAY_SECONDS,
          amount,
          description,
        })),
      },
    ],
  };
}

function accountSet(nowSeconds, startSeconds) {
  const org = { name: 'Bramblewood Bank', 'sfin-url': 'https://bridge.simplefin.org/simplefin' };
  return {
    errors: [],
    accounts: [
      {
        org,
        id: 'bramblewood-card',
        name: 'Bramblewood Card',
        currency: 'EUR',
        balance: '-1234.56',
        'balance-date': nowSeconds,
        transactions: cardTransactions(nowSeconds, startSeconds),
      },
      {
        org,
        id: 'bramblewood-travel',
        name: 'Bramblewood Travel Saver',
        currency: 'USD',
        balance: '2500.00',
        'balance-date': nowSeconds,
        transactions: [],
      },
    ],
  };
}

function connectionOf(request) {
  const [kind, encoded] = (request.headers.authorization ?? '').split(' ');
  if (kind !== 'Basic' || !encoded) return {};
  const [user, password] = Buffer.from(encoded, 'base64').toString().split(':');
  const [scenario, day] = user.split('_');
  return password === PASSWORD && SCENARIOS.includes(scenario) ? { scenario, day } : {};
}

// The connection's day while it lasts, or else the time now.
function secondsAt(day, now) {
  const end = day ? Date.parse(`${day}T23:59:59Z`) : Infinity;
  return Math.floor(Math.min(end, now.getTime()) / 1000);
}

function accounts(request, response, url, now) {
  const { scenario, day } = connectionOf(request);
  if (scenario === undefined || scenario === 'revoked') {
    response.writeHead(403).end();
    return;
  }
  if (scenario === 'outage') {
    response.writeHead(503).end();
    return;
  }
  if (scenario === 'rate-limited') {
    response.writeHead(429).end();
    return;
  }
  const nowSeconds = secondsAt(day, now);
  const start = Number(url.searchParams.get('start-date') ?? 0);
  const set = scenario === 'few' ? cardOfAFew(nowSeconds) : accountSet(nowSeconds, start);
  if (scenario === 'busy') set.accounts[0].transactions = busyCard(nowSeconds, start);
  const body = JSON.stringify(set);
  const half = body.slice(0, Math.floor(body.length / 2));
  if (scenario === 'bad-json') {
    // A complete response whose body stops halfway.
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(half);
    return;
  }
  if (scenario === 'cut-off') {
    // Promises the whole body, then the connection drops.
    response.writeHead(200, {
      'content-type': 'application/json',
      'content-length': Buffer.byteLength(body),
    });
    response.write(half, () => request.socket.destroy());
    return;
  }
  response.writeHead(200, { 'content-type': 'application/json' });
  response.end(body);
}

export function simplefin(request, response, now) {
  const url = new URL(request.url, `https://${request.headers.host}`);
  if (url.pathname === ACCOUNTS_PATH && request.method === 'GET') {
    accounts(request, response, url, now);
  } else {
    claim(request, response, url.pathname);
  }
}

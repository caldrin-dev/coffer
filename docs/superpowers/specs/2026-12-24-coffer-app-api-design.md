# coffer: the API ready for a phone app

Date: 2026-12-24. Status: proposed; the owner's decisions are in §11. Written against 0.5.0.

It extends §6.3 (authentication), §6.5, §6.6, §6.11 and §8.2 of `2026-10-30-coffer-design.md`, and takes "native
mobile apps" out of that spec's non-goals (§3). Notifications stay a non-goal.

## 1. What is being built, and for whom

A native iPhone app, made and released apart from coffer, that talks to one household's server through `/api/v1` only.
It is mostly for looking: where the money goes this year against last, whether things are on track, net worth,
investments, what is coming, what the agents did. Now and then a person files a purchase or answers an agent's
question.

- The server is one process with SQLite, often on a small machine that only a private network such as a VPN reaches.
  Apple's servers can't reach it, and it may not reach them.
- The app doesn't know the server's domain when it is built: a person types it once.
- A wrong "nothing changed" is worse than a slow answer: someone would trust an old figure.

### The choices

| Question | Choice |
|---|---|
| Signing in | coffer's own sign-in page in the system's sign-in sheet, with a passkey, a one-time code and PKCE |
| What the app holds | An app session of its own: one opaque token, listed and ended by the member |
| Is anything new? | One opaque `state` for the whole household, moved by every write unless the write says it is housekeeping |
| Live while open | The app asks "anything since this state?" and the server holds the question up to 25 seconds. No event stream |
| Background, push | Neither at first |
| Missing figures | Five new reads, one new mark on a category, and the agents' reports and questions |

## 2. What is there today

| Fact | Where | What it means |
|---|---|---|
| `/api/v1` takes agent tokens only, pages take the cookie only | `http/extract.rs` | The app has no way in as a person |
| A session has every account and area at its member's role; services tell a person from an agent by `Via` | `policy.rs`, `identity.rs` | A new kind of `Via` is decided in one place |
| No `ETag`, no conditional request, and `/api` answers carry no `Cache-Control` at all | `pages/mod.rs` sets it for HTML only | To be fixed with §4 |
| Every write commits through `StoreTx::commit`, and a test lists every opening that isn't an actor's | `store/lib.rs`, `write_openings.rs` | One place can notice every change |
| Not every write is audited: fetched rates, daily values, sync runs, last use | `AGENTS.md` | **The audit log can't serve as the change number** |
| A transaction's `revision` never moves for what a token can't see | `transactions/view.rs` | A household-wide number shown to a limited token would break that promise (§4.4) |
| The household's day is read when asked for | `household_time.rs` | Figures change at midnight with no write |
| Stopping drains requests for up to 160 seconds | `cli.rs` | A held request must end by itself when the server stops |

## 3. Signing in

### 3.1 The three ways

**A. Passkeys in the app itself.** Refused by how Apple ties apps to domains:

- Apple requires an associated domain with the `webcredentials` service for any passkey request from an app; without
  one the request fails [1]. The domains are in the app's entitlement [2], fixed when it is signed. A domain a
  household chose can't be there.
- The matching file, `/.well-known/apple-app-site-association`, is fetched by Apple's CDN, not by the phone, since iOS
  14 [2]. A server behind a VPN is never reached.
- The two ways around are not for a household. `?mode=developer` works only for an app signed with a development
  profile on a device where the person turned developer mode on. `?mode=managed` needs a device management profile
  [2].

So it would work only for someone who builds the app for their own domain. Left out.

**B. coffer's sign-in page in `ASWebAuthenticationSession`.** The system opens the page in a secure web view that the
app can't read, and gives the callback only to the app that started the session, even when another app registered the
same scheme [3]. The page is an ordinary web page at the server's own origin, so the passkeys members already have
work as they are. Only the phone has to reach the server.

**C. Pairing with a QR code from a signed-in browser.** It needs a second screen with a live session, and whoever
photographs the code first is signed in unless a confirmation is added. More to build, no safer.

**B is chosen,** as RFC 8252 asks of native apps: the system's browser, never a view of the app's own, with PKCE [4].
The RFC prefers a claimed `https` callback, which needs an associated domain, so the callback is a private scheme, the
reverse domain name of the app's maker. PKCE covers its weakness.

### 3.2 The flow

1. The person types the server's address. The app asks `GET /api/v1/server` (§8), which says it is a coffer and
   whether the two fit. Only `https` is accepted.
2. The app makes a random 32-byte verifier and a random `state`, and opens, in an ephemeral session,
   `/app/sign-in?challenge=…&state=…&device=…`. `challenge` is the base64url SHA-256 of the verifier. `device` is a
   label of 1 to 64 characters, shown as text and never trusted.
3. The page says in one sentence what is about to happen: *"Sign the coffer app on 'Ada's phone' in to this household.
   It will see and change what you can."* It asks for the username and the passkey. One prompt does it: the assertion
   is made for this app sign-in and nothing else.
4. When it verifies, the server makes a code: 32 random bytes, kept in memory as a hash with the member, the challenge
   and the label, for 60 seconds, usable once. The page goes to the callback with the code and `state`.
5. The app checks `state` and sends `POST /api/v1/app-sessions` with the code and the verifier. The answer is the
   token, shown only there, with the member and the session's id.

- **The callback is a constant of the server**, never a parameter, so there is nothing to redirect elsewhere.
- **No browser session is started.** The page sets no cookie, and one that is there is never enough: it always asks
  for the passkey, by the rule of §6.3 for what outlives a session.
- It is a new kind of ceremony with its own budget, as the four others have, so it can't be used up through sign-in or
  use up theirs. At most 4 codes wait per member and 32 in all.
- A wrong, used or expired code and a wrong verifier get one same answer, and a wrong verifier spends the code.
- The page's address is left out of `PAGES` in `browser_reports/fields.rs`, and its script never puts the code in an
  error.
- The default content security policy stands. `form-action 'self'` rules out redirecting a form to the callback, so
  the script navigates to it. **Try this first, on a real phone:** the build step starts with it, since a page opening
  a private scheme after an awaited passkey prompt is the one part no document promises.

### 3.3 What the app holds

**An app session: a row in a new table and one opaque token.** The token has its own kind in `secrets.rs`, so its hash
can never match a browser session or an agent token, and a visible prefix, `coffer_app_`, that secret scanners can
find. The row keeps the member, the label, when it was made and last used, when it expires and when it ended. Ended
rows stay, so the audit log can still name them.

No pair of access and refresh tokens: coffer looks the credential up at every request anyway and ends it at once, so a
pair would only add a way for a lost answer to sign the phone out.

| | |
|---|---|
| Kept | In the Keychain, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`: only while unlocked, never on another device or restored to one [5] |
| Renewed | By use, at most one write a minute, as sessions and tokens are now |
| Ends | After 90 days without use, one year after signing in at most, when the member or the app signs out, or when an admin disables the member |
| Also ends | When the member removes a passkey or re-enrolls, as every other session does now |

The two durations are constants (owner's decision 1). The browser's 7 and 30 days would make an app opened twice a
month ask nearly every time.

### 3.4 The app acts as the member

`Via` gets a third kind, `Via::App(AppSessionId)`:

- **Rights:** the member's own role, every account, every area, as a browser session has.
- **Not a session for credentials.** `Requirement::Session` stays the browser's alone, so with no further rule an app
  session can't add a passkey, make a token, invite anyone, change a role or forget a connection. Those stay on
  coffer's pages, behind their fresh passkey check; nothing the app can call needs one. A stolen phone token can
  therefore never make itself permanent.
- **Refused at `/mcp`,** which is for agents.
- **In the audit log** the actor is the member with `app`, the session's id and label, beside `agent`. It takes one
  nullable column. An entry reads "Ada, on 'Ada's phone'". Where a row stores only member and agent (attributions,
  covers, settlements), the app reads as the member signed in, which is true.
- `GET /api/v1/me` answers `app` for an app session and `agent: null`. For an agent token nothing changes.

**The account page** lists the member's apps with label, first and last use, and a button to end one or all, which
takes only access away and so asks for no passkey. The app signs out with `DELETE /api/v1/app-sessions/current`.

## 4. "Has anything changed?"

### 4.1 One state for the household

`GET /api/v1/changes` answers:

```json
{ "state": "k3J9…", "today": "2026-12-24" }
```

`state` is opaque: compare it, never order it or read it. Every answer to a `GET` carries the same value in its
`ETag`, as `W/"<state>"`. So the app has one rule: **what it stored is current while its tag holds that `state`.**
Opening the app costs one small question when nothing moved.

`If-None-Match` is honoured and answers `304`, which is standard and costs a comparison. The tag is weak: it says the
content means the same, not that the bytes are the same. `If-None-Match` compares weakly anyway [6].

### 4.2 What moves it

`state` is a keyed digest of everything an answer can depend on:

| Part | Covers |
|---|---|
| A number in the database, one more for each transaction that changed a row | Every write: people, agents, syncs, rates, daily values, settings, roles, disabled members, and commands run beside the server |
| The household's day | Midnight, and a change of time zone |
| A random value made when the server starts | A new version that calculates differently, a changed environment variable, a restored backup whose number went back |
| The credential | One person's stored answer used for another on the same phone |

Not one number per area. A change to a transaction moves spending, buckets, free money, the forecast, the projection
and net worth: nearly every screen reads nearly everything. A map from tables to screens is exactly where a wrong
"nothing changed" would come from.

### 4.3 Why it can't wrongly say "nothing changed"

1. **Moving is the default.** `StoreTx::commit` compares SQLite's `total_changes()` with its value when the
   transaction opened, and adds one to the number in the same transaction. A new feature needs to remember nothing.
   The number and the change commit together or not at all.
2. **Staying quiet is what has to be asked for,** with a reason from a short enum: when a credential was last used,
   and reserving or releasing an idempotency key. Without the first, the app's own requests would move the state once
   a minute and it would never settle. A test lists every quiet transaction with its count per file, as
   `write_openings.rs` does for openings.
3. **The tag is taken before the answer is read.** A change in between leaves new figures under an old tag, and the
   next question says "changed". Taken after, it could leave old figures under a new tag for good. This order is the
   one rule a reviewer must check first.
4. **Nothing finer than a day may show.** A test asks every tagged `GET` at the first and the last minute of one
   household day, with no write in between, and compares the bodies. An operation that fails it (`getMe`, if it says
   when a session ends) carries no tag and `Cache-Control: no-store`.
5. **Another test makes every write.** For each operation listed in `tests/it/grants/areas/operations.rs`, a success
   that changed something moves the state.

What it does wrongly say is "changed": a sync that found nothing costs one reload.

**Cost.** In a bare SQLite trial on a developer's machine, in WAL mode: 6 microseconds more per commit and 2 to read the
number. The build step measures both on a small machine.

### 4.4 Who gets it, and caches

A token limited to some accounts would learn from the state that something moved in accounts it can't see. `revision`
was built never to tell that. So the state, the tags and `/changes` are for app sessions and for tokens that see every
account at `transactions`. Others get a 403 from `/changes`, and no tag.

Tagged answers get `Cache-Control: private, no-cache` and `Vary: Authorization`: no shared cache may store them, and a
private one must ask before using them [7]. Every other `/api` answer gets `no-store`.

The app keeps its own copy in a file under complete protection, with the tag beside each answer, and turns `URLCache`
off, whose files it can't place or protect one by one. It erases the copy on signing out and on a `401`.

## 5. Live while the app is open

### 5.1 The choice

| | Plain polling | A held question | Server-sent events |
|---|---|---|---|
| Time to see a change | The interval | Under a second | Under a second |
| On the phone | A timer | A loop over an ordinary request | A parser and reconnecting by hand: `URLSession` gives bytes or lines, no event source [8] |
| Proxies | Nothing to know | Nothing under 60 s | Buffering to turn off, idle limits, a comment every 15 s or so [9] |

A stream would say one thing a few times a day, and the app would have to ask anyway. **The held question is chosen:**
the live feel of a stream with an ordinary request, and one parameter on an operation needed without it, so the app
can start before it exists.

### 5.2 `GET /api/v1/changes?since=<state>&wait=25`

- If the state differs from `since`, it answers at once. Otherwise it waits for a change, up to `wait` seconds (0 to
  25, by default 0), and answers with the state as it is then.
- A commit wakes the waiting requests through a `tokio` `watch` channel. The request subscribes **before** it reads
  the number, so a commit in between isn't missed. It holds no database connection while it waits.
- Midnight and a write by another process (a command run beside the server) ring no bell. The end of the wait catches
  both, within 25 seconds.
- After waking it waits one second more, so a sync that commits thirty times is one answer or two.
- It checks the credential again before answering. Ending an app session is itself a write, so it wakes the request,
  which answers `401` at once. An expiry shows within 25 seconds.
- When the server stops, every waiting request answers at once, or it would hold up the drain.
- At most 4 wait per credential and 32 in all. Past that it answers without waiting: a slower refresh, never an error.
- `wait` stays well under the 60 seconds after which `URLSession` gives up by default [10], and under common proxies'
  idle limits. `docs/configuration.md` will say what a proxy must allow.

### 5.3 In the app

- **On coming to the front:** show the stored figures with their time ("as of 08:10"), ask `/changes`, reload what the
  screen shows if the state moved, then start the loop.
- **The loop** never asks more often than every 5 seconds when nothing changed. After a failure it waits 1, 2, 4 and
  so on up to 30 seconds, and starts over when the network comes back.
- **Reloading replaces figures in place,** with no spinner over them. Leaving the front ends the loop.
- **Server unreachable** is a normal state, since the VPN may be off: stored figures, their time, one quiet line.

### 5.4 In the background: nothing at first

**Background refresh** is left out: the phone is mostly locked then, the VPN may be down, and the token would need a
weaker Keychain class, all to save a second on opening. The API needs nothing more for it.

**Push notifications** are left out. A server that holds the app maker's signing key sends them through Apple [11].
That key can't be given to every household, so someone would run a relay that learns when each household has news, and
coffer's outbound allow-list would open to it. A silent push may be throttled or never arrive [12]. Nothing here is
urgent: a question waits until the app is opened (§7.5).

## 6. Writing from the app

Every operation of `/api/v1` is open to it, at the member's role. These are the ones its screens need:

| What a person does | Operation | Two people at once | Answer lost, sent again |
|---|---|---|---|
| File a purchase, split it, mark it reviewed | `updateTransaction`, `batchUpdateTransactions` | `expected_revision`, 409 if it moved | 409; read it, the change is there |
| Say a bill is paid or skipped | `settlePlanItem`, `unsettlePlanItem` | Last one stands, both audited | Same result |
| Set a category apart (§7.2) | `updateCategory` | Last one stands | Same result |
| Answer an agent (§7.5) | new | First answer stands, 409 for another | Same answer again succeeds |
| Enter a purchase by hand | `createTransaction` | Not applicable | `Idempotency-Key` |

**Rules for the app**

- Always send `expected_revision`. On a 409 read the transaction again. If it already says what the person asked for,
  that is success; otherwise show both and let them choose. Never resend with the new revision by itself.
- Send an `Idempotency-Key`, a new UUID for each action, on every create that takes one. It is kept across retries,
  not made again for each.
- Don't queue writes while offline: an edit made on last week's figures and sent today is the conflict this avoids.
  Say the server can't be reached and keep the form.

**Reach of idempotency keys:** every create but `createAccountForProviderAccount`. That one, binding and merging
refuse the second time, so nothing is added. **No revisions on categories, plan items or accounts:** a patch sends
only the fields a person changed, so two people collide only on one field, and the audit log keeps both.

## 7. What the screens need

### 7.1 Screen by screen

"Trips" are waits one after the other; calls side by side count as one.

| Screen | Today | Calls, trips | Missing |
|---|---|---|---|
| Home, this year against last | `getSpending` twice, `getFreeMoney`, `getNetWorth`, `getFuture` | 5, 1 | Like for like without the big irregular costs; saved this year against last |
| Home, the next 12 months | `getForecast` with `horizon_months=12`, `getCashProjection` | 2, 1 | Each date: the forecast gives an item's first and last date and a count, the projection only 3 months |
| Where the money goes, one category open | `getSpending` twice, then `listTransactions` | 3, 2 | The same; the largest purchases first, since the list goes by date |
| Several years | `getSpending` once per 3 years, `getNetWorth` by month | 3 to 5, 1 | Years to the same day, in one answer |
| Net worth and why it moved | `getNetWorth`, `getFuture` | 2, 1 | The why |
| Investments | `getNetWorth` with `account_points` | 1, 1 | Paid in against earned; holdings |
| What the agents did | `listAudit`, page after page | many | A summary, the weekly report, the question |

With §7.2 to §7.5 every screen is one trip. **No operation answers a whole screen:** the design isn't settled, and the
calls run side by side. **The app never works out** comparison dates, schedules or what counts as spending: a second
copy of those rules in Swift would one day disagree with the pages and the agents.

### 7.2 Spending against the same time last year

The data is there. What is missing is one place for the dates, and which categories stand apart.

**A mark on a category, `set_apart`:** true for what is big and not monthly, such as taxes or school. It is the
household's, changed with `updateCategory` in the `categories` area, off by default. It applies to every year at once,
so both sides follow one rule. Single purchases have no mark: a new roof goes in a category of its own.

**`GET /api/v1/reports/spending-comparison?span=month|quarter|year|years`**, with optional `category`:

- The period so far, through the household's today, and the same dates a year earlier. A 29 February compares with the
  28th. Each side says its first and last day.
- `years` gives up to 10 calendar years, each to the same day of the year and, when it is over, whole.
- Per currency, never converted, as in `getSpending`: `everyday` and `set_apart` apart, each with its total and a line
  per category for both sides, and the two together, so nothing hides.
- What has no category yet has its own line on both sides.
- With `category`, also its 10 largest purchases on each side: what explains the gap.
- **History that is too short is said, not guessed.** Banks often give only the last months when first connected. When
  the earlier side begins before the household's first transaction, it is `null` with `history_from`. The app then
  says "nothing to compare with before March".

It reads through the same store fragments as `getSpending` and one test holds the two equal.

### 7.3 What is coming, by date

**The data is there.** `GET /api/v1/coming?through=<day>`, at most 12 months ahead: each planned bill, income and
one-off with its date, amount, direction, whether it is approximate, and whether its category is set apart; goals by
their due date. The forecast's own occurrences, not a second calculation. Budgets are left out: they have no day.

### 7.4 Why net worth moved, and paid in against earned

**`GET /api/v1/reports/net-worth-change?from=…&to=…`** in the display currency: the value on both days and the parts
between them. The parts always add up, because the last one is what is left.

| Part | From | Sure? |
|---|---|---|
| Saved | Income less spending outside investments and loans, less what was sent to loans, plus what reached investments without passing through another account | As sure as the filing |
| Paid down | Change of what loans and mortgages owe | Yes |
| Earned | Investments' change less what was paid in | An estimate, see below |
| Revalued | Change of homes, vehicles and the like, entered by hand | Yes, on the days entered |
| Exchange rates | Balances held in another currency at the two days' rates | Yes |
| Accounts added or closed | An account whose first value falls in the period: it arrived, nobody earned it | Yes |
| Not explained | The rest | Shown, never spread over the others |

*Saved* is close to the monthly saving of `getFuture` but can't be it: that one counts dividends and loan payments as
saved, which here belong to *earned* and *paid down*. The answer says so.

**Paid in and earned, per investment account,** in the same answer:

- *Paid in* is the net of transactions on the account that are linked to an account outside the investments, plus
  those filed as a transfer without a link.
- *Earned* is the change of the balance less paid in. Dividends and fees inside the account are part of it.
- *Not filed* is what sits on the account with no category and no link. It could be a pay contribution or a dividend.
  While it isn't zero the split is `provisional`, with the amount.
- An account known only by balances, with no transactions, answers its change and `paid_in: null`.

**This one needs a person or an agent as well as code.** Contributions taken from pay never pass through a bank
account, so nothing links them; someone has to file them as transfers, or write a rule that does. Over short periods
the split is rough, since a balance and its transactions can be reported on different days.

**Holdings, cost and returns** aren't in coffer, and SimpleFin's protocol documents none. They need Plaid's
separate investments product, or entry by hand, and a design of their own.

### 7.5 What the agents did, and their questions

**What they did can be counted already:** `GET /api/v1/agent-activity?from=…&to=…` counts the audit log's entries per
agent and kind of change: purchases filed, bills settled, transfers linked. coffer counts, so an agent can't overstate
its work. It needs the audit log's own access.

**The weekly report is new.** `createAgentReport`: the period, up to 600 characters of plain text and up to 5 findings
of 200. `listAgentReports` reads them.

**A question is new.** `createQuestion`:

- At most 3 open per agent. The question in up to 300 characters, 2 to 4 answers of up to 60, what happens if nobody
  answers (required), an optional transaction or plan item it is about, and a last day.
- `answerQuestion` takes one of the answers. **Only a person can answer**, signed in or from the app: an agent must
  not answer for the household.
- **Answering changes nothing in coffer.** The agent reads it with `listQuestions` at its next run and acts with its
  own rights, under its own name in the audit log.

Both are written by tokens with a new area, `reports`, and need every account at `transactions`, since their words may
be about any of them. Both get MCP tools, except answering.

**An agent's words are untrusted.** They may repeat what a stranger wrote in a payment's description. They are stored
as plain text without control characters, shown with the agent's name, never made into links, and no answer carries an
action coffer would run.

## 8. Two programs released apart

**`GET /api/v1/server`**, without a credential:

```json
{ "product": "coffer", "level": 3, "oldest_app_level": 1 }
```

- `level` goes up by one when something an app may need is added. The app knows the level each screen needs and the
  least it can work with.
- `oldest_app_level` goes up only if something an older app relies on had to change.
- It doesn't give the version of coffer. To a stranger that is a list of known weaknesses.

The app says plainly which side is too old: "Update coffer" when the server is below what it needs, "Update the app"
when it is itself below `oldest_app_level`, with the stored figures still readable. When one screen needs more than
the server has, only that screen says so. It asks at sign-in, then once a day, and when it can't read an answer.

**What `/api/v1` promises:** operations, answer fields and optional parameters may be added; none is removed, renamed,
made narrower or newly required. **A new value of an enum counts as an addition**, so the app must read a value it
doesn't know as "other". Generated Swift enums fail on one unless told not to, so the Swift library has a test for it.
A CI check compares `docs/api/openapi.json` with the last release's and fails on anything else. What must break goes
to `/api/v2`, beside v1 for a time.

## 9. What a reviewer should attack

1. **Another app takes the code** by registering the same scheme: useless without the verifier. Or it opens the sheet
   itself with its own challenge: the person must still pass their passkey.
2. **A link sent to a member** that opens `/app/sign-in` with an attacker's challenge. The code goes to the member's
   own phone, where the app started no sign-in and refuses the `state`. The label is a lure too: it is shown quoted,
   after coffer's own sentence.
3. **Racing the code:** used twice at once, tried after 60 seconds, after the member was disabled, or with a second
   verifier. Exactly one app session may ever come of it, and the member is read again under the write lock.
4. **A stolen app token.** It reads everything until it is ended. It must reach no credential, no page and not `/mcp`.
   Check each `Requirement::Session` and each `matches!` on `Via`.
5. **What outlives an end.** After ending an app session, disabling its member or removing a passkey: a request in
   flight, a held `/changes`, an idempotent replay. `begin_for` must know the new kind.
6. **A tag taken too late**, or shared between credentials (§4.3, §4.4).
7. **A limited token learning of hidden accounts** through the state, a tag, `/changes`, the agents' counts or a
   question's subject.
8. **Held requests used to exhaust the server:** many credentials, connections dropped and reopened, a held request at
   shutdown.
9. **Operations without a credential:** `/api/v1/server`, the page and the exchange. Memory stays bounded, and they
   tell no more than sign-in does about which usernames exist.
10. **Agents' words** as a lure, as an instruction to the next agent that reads them, or as markup.
11. **A lost phone.** The Keychain item and the stored figures. The app should offer Face ID on opening and cover its
    screen when it leaves the front.

`docs/threat-model.md` gains the app session as an asset in the first build step.

## 10. Build steps

Each is one pull request with its documentation, API snapshot and tests. Steps 1 to 3 let work on the app start
against a real server; 5 to 9 don't depend on each other, but for 9 on 8's area.

1. **App sessions.** The table, `Via::App`, the token kind, the policy, the audit column, `createAppSession`,
   sign-out, `getMe` and `/api/v1/server`. *Accepted when* an app session reads and writes as its member in the policy
   tests; every credential operation and `/mcp` refuse it; the audit entry names the app; ending it, disabling the
   member and removing a passkey each stop a write already in flight. Security review.
2. **The sign-in page** and the list of apps on the account page. *Accepted when* a small test app signs in on a real
   phone, over a private network, with a passkey made in a browser, begun with the check of §3.2; the end-to-end tests
   do the same with the soft passkey; a code fails when reused, late or with a wrong verifier. Security review.
3. **The state.** The number, quiet transactions, `/api/v1/changes` without `wait`, tags, `304` and cache headers.
   *Accepted when* the tests of §4.3 pass; a limited token gets no tag; a restart moves the state; the cost is
   measured on a small machine and written in the pull request.
4. **The held question.** `wait`, waking, limits, stopping. *Accepted when* a write by an agent is answered in under 2
   seconds; ending the session answers `401`; the server stops at once with 32 waiting; an unwoken change, midnight
   among them, shows within 25 seconds.
5. **Spending compared**, with `set_apart` on categories, its box on the categories page and its MCP tool. *Accepted
   when* its totals equal `getSpending`'s for the same dates; `everyday` and `set_apart` add up to the whole; a leap
   day, a short history and two currencies are covered.
6. **What is coming, by date.** *Accepted when* its amounts add up to the forecast's for the same window.
7. **Why net worth moved**, with paid in and earned per account. *Accepted when* the parts add up to the change
   exactly in every fixture, and an unfiled deposit makes the split provisional instead of looking like a gain.
8. **What the agents did:** the counts and the weekly report, with the `reports` area. *Accepted when* the counts
   match the audit log and a token without the area is refused.
9. **Agents' questions.** *Accepted when* no agent token can answer one, a second different answer is a 409, and a
   question with markup or control characters shows as plain text or is refused. Security review.
10. **The promise of `/api/v1` checked in CI** (§8), before the app's first release. *Accepted when* removing a field,
    or requiring a new one, fails the check.

**Left out, on purpose:** passkeys inside the app, QR pairing, an event stream, change numbers per area, background
refresh, push, offline writes, a whole-screen operation and holdings. None is made harder by what is chosen.

## 11. The owner's decisions

1. **How long does the app stay signed in?** Recommended: until 90 days without opening it, and once a year in any
   case. Longer means a forgotten phone keeps its access longer, though you can end it from the account page.
2. **Should your phone buzz when an agent has a question?** Recommended: no. You see it when you next open the app.
   Buzzing means that a service outside your home learns when coffer has news, and someone has to run it.
3. **When you tap an answer, should coffer act at once, or the agent at its next run?** Recommended: the agent. It can
   take until its next run to show, and a mistaken or tricked question can then never change your money by itself.
4. **Is "big and not every month" one list for the whole household?** Recommended: yes, chosen per category, so that
   everyone and the agents see the same "everyday" figure.

## Sources

Read on 2026-12-24; RFC 8252, RFC 9111 and the event stream standard only as extracted passages. A search found
nothing official on changes to these parts in iOS 27, so the trial on a phone (step 2) is what confirms them.

1. Apple, [Supporting passkeys](https://developer.apple.com/documentation/authenticationservices/supporting-passkeys)
2. Apple, [Associated Domains Entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.associated-domains) and [Supporting associated domains](https://developer.apple.com/documentation/xcode/supporting-associated-domains)
3. Apple, [ASWebAuthenticationSession](https://developer.apple.com/documentation/authenticationservices/aswebauthenticationsession)
4. [RFC 8252](https://www.rfc-editor.org/rfc/rfc8252), OAuth 2.0 for native apps, §5, §6, §7.1, §7.2 and §8.1
5. Apple, [kSecAttrAccessibleWhenUnlockedThisDeviceOnly](https://developer.apple.com/documentation/security/ksecattraccessiblewhenunlockedthisdeviceonly)
6. [RFC 9110](https://www.rfc-editor.org/rfc/rfc9110), HTTP semantics, §8.8.1, §8.8.3 and §13.1.2
7. [RFC 9111](https://www.rfc-editor.org/rfc/rfc9111), HTTP caching, §5.2.2.4 and §5.2.2.7
8. Apple, [URLSession.bytes(for:delegate:)](https://developer.apple.com/documentation/foundation/urlsession/bytes(for:delegate:))
9. WHATWG, [Server-sent events](https://html.spec.whatwg.org/multipage/server-sent-events.html)
10. Apple, [timeoutIntervalForRequest](https://developer.apple.com/documentation/foundation/urlsessionconfiguration/timeoutintervalforrequest)
11. Apple, [Setting up a remote notification server](https://developer.apple.com/documentation/usernotifications/setting-up-a-remote-notification-server)
12. Apple, [Pushing background updates to your app](https://developer.apple.com/documentation/usernotifications/pushing-background-updates-to-your-app)

# coffer — limits on every endpoint

Status: proposed 2026-12-24. Nothing here is built. Two decisions wait for the owner (§11).

## 1. The short version
- **A signed-in browser, an agent or the app gets places, not a quota.** Each credential has 4 requests running and 12
  more waiting. A request over the pace waits a moment instead of being refused. Only a 17th at once, or a
  wait of over 10 seconds, is refused.
- **No request is refused for its address.** There is no password to guess, and behind a proxy or a VPN everyone may
  share one address. Counting it is how other servers lock their users out (§4).
- **Signing in has places of its own,** and a stranger can no longer push a member's sign-in out, which works today.
- **Slow and piled-up connections end:** time limits on headers and bodies, and at most 256 connections.
- **Nothing to configure.** A flood is for a firewall, a proxy or a VPN, and the docs will say so.

## 2. What protects coffer today
| What | Today | Enough? |
|---|---|---|
| Body size | API and MCP 256 KiB, pages and ceremonies 64 KiB, browser reports 8 KiB | Yes; ceremonies can be lower |
| Items in a request | Batch 200, splits 50, page 200, net worth 1,000 points, spending 36 months, dry run 20,000 rows | Yes |
| Time on a request | MCP only: a tool 30 s, a request 45 s | **No** for the API and pages |
| Time on headers, a body, a stalled answer | None. `axum::serve` can't be configured and gives hyper no timer, without which its 30 s limit is off [1] | **No** |
| Connections | No limit | **No** |
| HTTP/2 | Not compiled in (`h2` isn't in `Cargo.lock`), so its reset floods can't happen | Yes, keep it so |
| Running at once | MCP only: 16 tools, whoever sends them | **No:** one token can take them all |
| Database | 10 connections (sqlx's default), first come first served, 30 s wait. One writer, 15 s wait | **No** |
| Sign-in ceremonies | 64 pending, 4 per member, the oldest dropped | **No** (below) |
| Enrollment, passkey checks | 32 and 64 pending; an enrollment needs a link, a check a session, with 4 per session | Yes |
| Syncs | Per connection: 15 min apart (SimpleFin 1 h) and a daily budget | Yes |
| Plaid Link, connection changes | 20 per member in 10 min; 4 at once in all, 10 s wait, then `busy` | Yes |
| Browser reports | 5 per client (the last `X-Forwarded-For` entry, whoever sent it) and 20 in all a minute reach the log | Yes, it bounds the log |
| `Idempotency-Key` | A create sent again is done once, for 24 h | Yes, it makes waiting and retrying safe |
| `/healthz`, static files, `/api/v1/openapi.json` | No credential, no limit. The last is built anew each time, 424 KB | The document: **no** |

### Measured
On a laptop, with a **debug build** whose dependencies are lightly optimised, 20,001 transactions over 6 years, 10
accounts, about 22,000 daily values. A release build is faster and a small board slower, so read these as proportions.
Step 2 measures both.

| One request | Time | Answer |
|---|---|---|
| `getMe`, `countReviewQueue`; 200 transactions; a search that finds nothing | 1 to 2 ms; 9 ms; 6 ms | up to 173 KB |
| Buckets, free money, forecast, projection, needs a look, future | 19 to 29 ms each | 1 to 23 KB |
| Net worth, 6 years by month; spending over 36 months | 10 ms; 112 ms | 196 KB; 5 KB |
| A rule's dry run; the rule applied to 633 rows; taken back | 257 ms; 1.8 s; 0.5 s | |
| A batch of 200 reviews; an old balance; the display currency changed | 135 ms; 12 ms; about 100 ms, under the write lock | 206 KB |

| Many at once | What happened |
|---|---|
| One token, 64 spending reports side by side | **Another token's `getMe` took 5.8 s** and beginning to sign in 1 s |
| The same with 8 side by side | `getMe` 3 ms, 10 ms at worst |
| 64 clients with a bad token, or on `/login` | 39,000 answers a second, and others' requests still took 6 ms, 11 at worst |
| 400 connections that send nothing, or half a request | None closed (watched for 48 s). 0.4 to 0.9 MB of memory each, not given back |
| 4 sign-ins begun by a stranger while a member answers the passkey prompt | **The member is refused, "passkey prompt expired"** |

So what hurts is **side by side** work on the database, and connections that stay. A cheap refusal costs about as much
as a 401 already does: refusing anonymous requests sooner would save almost nothing.

## 3. Normal use, which no limit may touch
| Who | Peak | From |
|---|---|---|
| An agent working through a backlog | 16 calls in 25 s, 39 a minute at the fastest, **5 side by side** | 72 recorded runs, 343 calls; the 10 runs of two smaller trials are lower |
| Three agents at once | 15 side by side on 3 tokens, 120 a minute | The same, times three |
| A weekly audit | About 60 calls in some minutes: pages of 200, reports, batches | Estimate |
| The app opening | 5 reports side by side, and one question held for 25 s | The app's API design, §5.2 and §7.1 |
| A browser page | 1 page and its static files, 6 connections | |
| A bulk import by a script | 5,000 creates one after the other, as fast as coffer answers | Estimate; there is no bulk create |

The runs carry no time for each call: a rate is a run's calls over its length, and "side by side" is read from the
order of calls and answers. The import decides the shape. Any quota low enough to matter would refuse it. Making it
**wait 100 ms per write** does not: a script that sends one at a time only goes slower.

## 4. What others do, and what it cost their users
- **OWASP** asks for limits on time, memory, sizes and rate, stricter where an operation is sensitive [2], and for
  read timeouts against slow clients [2]. It wants failed sign-ins counted by account, not address, and warns that
  this lets a stranger lock the owner out [2]. That advice is about passwords. coffer has passkeys and 256-bit tokens.
- **Vaultwarden** counts sign-ins by address: one a minute after 10. Its settings now warn that behind a proxy it
  doesn't trust, every client shares one address and gets "Too many requests" [3].
- **Home Assistant** can ban an address after failed sign-ins, and the ban doesn't expire. It has a list of trusted
  proxies for it [4], and its forum has many threads on banning one's own proxy [4].
- **Actual** allows 500 requests a minute per address and limits sign-ins further. Until May 2026 successful sign-ins
  counted too, which broke programs that sign in for each operation [5].
- **Immich** had no limit on sign-in when users asked for one, and they turned to fail2ban or the proxy [5].

**Waiting or refusing.** Fixed windows let twice the limit through at a turn. A token bucket and GCRA allow the same
traffic; GCRA keeps one time per client and says exactly how long to wait, which is what a server that delays needs.

**Crates.** `governor` 0.10.4 (December 2025, repository active in August 2026) is sound GCRA. `tower_governor` 0.8.0
(August 2025) counts by address and refuses. Neither does places, which matter more here. The pace is one stored time
and an addition, about 40 lines beside `tokio`'s fair `Semaphore`, so **coffer writes its own and adds no crate**.
`hyper` and `hyper-util` become direct dependencies; they are in the tree already.
**Headers.** `RateLimit` is still a draft: version 12, of 20 November 2026, whose own examples disagree with its
syntax [6]. It would announce a quota coffer doesn't have. `Retry-After` is standard and enough [6].

## 5. The rules
### 5.1 What is counted

**The credential:** a token, a browser session or, later, an app session. Not the member, so a person's runaway agent
doesn't slow that person's phone.

| Each credential | | Why |
|---|---|---|
| Requests taken in | 16: 4 run, the others wait their turn | Over three times the 5 seen side by side |
| Pace of reads | 20 a second after 100 at once | 30 times the fastest agent |
| Pace of writes | 10 a second after 100 at once | 5,000 creates in about 8 minutes, while a loop gone wrong writes at most 864,000 a day |
| Writes running | 1 | SQLite has one writer [7]: a second would only hold a place while it waits |
| Reports running | All the server's places for reports but one, at least 1 | So one stays free for somebody else, where there are two or more |

| The whole server | | Why |
|---|---|---|
| Requests of credentials running | 8 | Below the database's connections, so none waits for one unseen |
| Reports among them | Processor cores less one, from 1 to 3 | They also calculate, on the threads that answer everyone |
| Sign-in and enrollment running | 2, apart from the 8 | Neither can hold up the other |
| Database connections | 16, up from 10 | 8 and 2 as above, the rest for syncs, jobs and `/healthz` |

Places go in order of asking. As one credential has at most 4 requests in that line, a member waits behind at most 4
of each busy one, whatever it sends. **A request waits 10 seconds at most,** then gets a 503.

**The order matters:** credential checked, one of the 16 taken, **body read whole**, pace, write turn, report place,
place. A slow body therefore never holds a place, for members or for signing in. Every request takes these in the same
order, so two can't wait for each other.

### 5.2 Without a credential
- **A bad or missing credential** is refused before the body is read, as now. That costs one indexed read.
- **Signing in is never refused for its rate.** It waits for one of 2 places. Beginning took 1 to 3 ms, and at most
  256 connections exist (§7), so even a flood puts well under a second of work ahead of a member on the laptop.
- **A stranger can't push a sign-in out.** coffer stops keeping pending sign-ins. The ceremony id becomes the ceremony
  itself, sealed (XChaCha20-Poly1305, as in `vault.rs`) under a random key made at each start, with its expiry.
  Nothing is stored, so there is nothing to fill or evict. A ceremony whose answer **verified** is remembered until it
  expires, so an answer still works once; only a passkey's holder can add to that list. A restart ends pending
  prompts, as now. `webauthn-rs` allows it behind a feature named as dangerous because of that replay.
- **`/api/v1/openapi.json`** is serialised once at start.
- **A guessable secret,** such as a short pairing code, would need its own count of failures. There is none today.

### 5.3 Behind a proxy or a VPN
Nothing changes. A forged `X-Forwarded-For` gains nothing and can't get somebody else refused, and no list of trusted
proxies can be wrong. Browser reports keep their count of it: the worst a forged one does is spend the 20 log lines a
minute. Only the number of connections (§7) looks at an address, the real one of whoever connects.

## 6. Every route in a class
The class is an argument of the function that adds a route, so a route without one doesn't compile. A test compares
the list below with the OpenAPI document (83 operations), the pages' routes and the tools.

| Class | Places | Body | Time once running |
|---|---|---|---|
| **Read** | 1 | none | 30 s |
| **Report** | 1, and one for reports | 256 KiB | 30 s |
| **Write** | 1, and the credential's write turn | 256 KiB, pages 64 KiB | 30 s |
| **Long** | as Report and Write together | the same | its own: batches of 100 with pauses, as now |
| **Provider** | Only one of the 16 | the same | its own, up to 160 s, as now |
| **Sign-in** | One of the 2 | 32 KiB | 10 s |
| **Held** | None: its own limit, 4 per credential and 32 in all | none | 25 s |
| **Open** | None | none, reports 8 KiB | 10 s |

A **GET is Read and anything else Write**, but for these:

| Class | API operations | Pages |
|---|---|---|
| Report | `getBuckets`, `getCashProjection`, `getForecast`, `whatIfForecast`, `getFreeMoney`, `getFuture`, `getNeedsALook`, `getNetWorth`, `getPlanVsActual`, `getSpending`, `dryRunRule` | GET `/`, `/forecast`, `/net-worth`, `/plan`, `/rules/{id}` (it shows a dry run) |
| Long | `applyRule`, `undoRule` | POST `/rules/{id}/apply`, `/rules/{id}/undo` |
| Provider | `createSimpleFinConnection`, `reconnectSimpleFin`, `removeConnection` | POST `/connections/simplefin`, `/connections/{id}/simplefin/reconnect`, `/connections/{id}/remove`; every `plaid` route |
| Sign-in | none | GET `/setup/{token}`, `/invite/{token}`; POST `/auth/enroll/*`, `/auth/login/*` |
| Held | `/changes` of the app's design, once built | none |
| Open | `getOpenApi` | `/login`, `/healthz`, `/static/*`, `/favicon.ico`, `/browser-reports`, whatever isn't found |

That leaves as **Read** and **Write**:
- **API reads:** accounts, balances, audit, categories, connections, sync runs, covers, FX coverage, rates and manual
  rates, household settings, thresholds, `getMe`, members, plan items, provider accounts and `previewUnbind…`, rules,
  transactions, `countReviewQueue`, transfer candidates and links.
- **API writes:** every other POST, PUT, PATCH and DELETE on accounts, balances, categories and groups, covers, future
  and household settings, emergency funds, manual rates, thresholds, plan items and settlements, provider accounts,
  rules, transactions, merges and transfer links. `syncConnection` too: it only queues, under the sync limits.
- **Page reads:** the other GETs under `/accounts`, `/account`, `/admin`, `/categories`, `/connections`, `/more`,
  `/plan`, `/rules` and `/transactions`.
- **Page writes:** the other POSTs there and under `/category-groups` and `/forecast`, `/auth/passkeys/*`, `/logout`.

**`/mcp`:** a tool takes the class of the operation it calls, from the same credential's 16, where the limit of 16
tools for everybody is today. Its 30 seconds start once it runs. Connecting and listing tools are Open once the token
is checked, and the request's limit of 45 seconds stays. A time limit drops the work, and an unfinished write rolls
back, as for the tools today.

## 7. Before the application
`axum::serve` is replaced by a loop of our own over `hyper`'s HTTP/1 server, with today's orderly stop.

| | Limit | Why |
|---|---|---|
| Connections | 256. Past that, new ones wait in the system's queue | At the 0.9 MB measured, about 230 MB |
| From one address (IPv6: one /64) | 192; more are closed | One machine can't take them all. Low enough to leave 64, high enough for a proxy that carries everybody |
| Headers | 16 KiB, 100 of them, **75 s** for the next request to arrive whole | hyper counts a kept connection's idle time in the same limit [1], so less would cut a proxy's idle connections |
| Body | 20 s from the headers, then a 408 | 256 KiB at 13 KB/s |
| An answer nobody reads | Closed after 60 s without a byte taken | Nothing else ends a client that stops reading |

**Memory is bounded by construction:** 256 connections, each with a buffer of at most 32 KiB beside its own state; 16
bodies of 256 KiB per live credential; 32 KiB for each sign-in; at most 10 requests running.

**What one process can't stop:** more traffic than the line or the processor carries, and an attacker with two
addresses who keeps 256 connections open. Members then can't get in, and `/healthz` fails too, so a supervisor may
restart coffer. For `docs/configuration.md`:

> **Who can reach coffer.** The safest place is a VPN such as Tailscale or WireGuard: a stranger can't send anything.
> If you put coffer on the internet, put a proxy in front, and don't publish coffer's own port. coffer shares its time
> fairly among the people and agents signed in, and ends connections that stall. It can't stop a flood: that fills
> your line or your processor before coffer can say no. Your proxy or firewall must do that part:
>
> - limit connections and new requests for each address. Allow at least 50 connections and 20 requests a second, and
>   exempt your VPN, where a household may share one address;
> - limit how long a client may take to send headers and a body (30 seconds is enough), and headers to 16 KiB;
> - let an answer take at least 60 seconds, since the app waits up to 25 for news and adding a bank takes longer:
>   allow 180 seconds on `/connections` and `/api/v1/connections`;
> - give the container a memory limit, 1 GB or more, so that trouble in coffer stays in coffer.

## 8. The answer when refused
| When | Status and `code` | `Retry-After` | `detail` |
|---|---|---|---|
| A credential's 17th request at once | 429 `rate_limited` (new) | 1 | "Nothing was done. This token already has 16 requests in progress. Wait for some to finish, then send this one again. Up to 4 at a time go fastest." |
| No place within 10 s | 503 `busy` | 5 | "Nothing was done. The server is busy. Wait 5 seconds, then send this again." |
| The body took over 20 s | 408 `request_timeout` (new) | none | "Nothing was done. The request took too long to arrive." |
| Over its time once running | 503 `busy` | **none** | "A change may or may not have been made: read it back before trying again.", as the tools say |

**One rule for every client: a `retry_after` means nothing was done, so wait that long and send the same again.**
Without one, read before repeating a write. This already holds for `sync_rate_limited` and Plaid's budget. Step 3
gives the tools' "too many running" and the "too many passkey prompts" refusals theirs.

- **MCP:** a refused tool is a result with `isError` and the same body, as other refusals are. The protocol says
  nothing about 429 [8], and a client may take an HTTP error for a lost connection. The instructions sent on
  connecting gain: "If a refusal has `retry_after`, nothing was done: wait that many seconds and make the same call
  again. It is not a permission problem."
- **Pages:** the error page, in words: "coffer is busy. Nothing was changed. Go back and try again in a few seconds."
  For work over its time: "Your change may have been made. Look before you try again."
- **The Swift library** passes `retryAfter` on today and waits only for `idempotency_in_progress`. It should wait
  `retry_after` plus up to 1 second at random, at most 3 times and 30 seconds in all, for reads and for writes, then
  give the error. It shouldn't send more than 8 requests at once, the held question apart.

## 9. In operation
- **Nothing is configurable.** The numbers stand far from normal use, and each setting is one more to get wrong. A
  person sees nothing in normal use, and the page of §8 otherwise.
- **The log:** at most one `WARN` every 5 minutes, with how many were refused of each kind and the id of the
  credential refused most. Nothing per request, no address, no path. `/healthz` failing logs an `ERROR` each time
  today, which a stranger can repeat while the database is busy: once a minute instead.
- **The limiter's memory:** an entry exists only for a credential that was checked, about 200 bytes. One with nothing
  running and its pace recovered is removed at the next sweep, at most once a minute. Strangers can't create any.
- **The clock:** time comes from `tokio`'s monotonic clock, not the household's `Clock`, since these are durations and
  no date. A clock set back changes nothing. `AGENTS.md` gets that exception. A restart only gives each credential
  its first 100 again.

## 10. For the reviewer
**Attacks to try**
1. One token with 500 reports side by side, then three tokens: another member's `getMe`, a sign-in, `/healthz`.
2. Slow headers, slow bodies and unread answers, with and without a credential. Slow sign-in bodies must hold no place.
3. Sign-ins begun without pause while a member answers the prompt. An answer sent twice, after expiry, after a
   restart, for another member, and with a sealed ceremony changed by one bit.
4. Requests dropped while they wait: every place must come back. The same for a panic and a time limit.
5. The class of a tool against its operation's; a batch of tool calls in one body; a `HEAD` on a report.
6. A token ended while its request waits: `begin_for` must still refuse the write.
7. Two requests that each need a second database connection while holding one, at the 16 (step 2 looks for these).

**What stays possible**
- An authorised agent can still do harm slowly. Areas, the audit log and ending its token are for that.
- A member who makes many tokens gets as many shares. Making one takes a passkey, so an agent can't.
- A write waits behind another credential's writes for SQLite's lock, up to 15 s, in no fair order.
- Many readers without a gap keep SQLite's log file from being reset, so it grows until one comes [7].
- Whether a username exists, as today. A proxy that sends a body on as it arrives passes slowness on.

## 11. For the owner
1. **May coffer count nobody by address?** *Recommended: yes.* It can then never lock your household out behind a VPN
   or a proxy, and needs no setting. The cost: a stranger who hammers an exposed server is slowed by your proxy or
   firewall, not by coffer. The alternative adds a setting for trusted proxies, and trouble when it is wrong.
2. **Do we still tell strangers to keep coffer behind a VPN?** *Recommended: yes.* The internet with a proxy in front
   becomes a described second choice, no longer something coffer "is not designed" for, as the threat model says now.

## 12. Steps, one pull request each
1. **Connections.** The loop of §7, the document serialised once, the text for `docs/configuration.md`. *Accepted
   when* half a header, an idle connection and an unread answer are closed on time; the 193rd connection from one
   address is closed and another address still gets in; a body that trickles gets a 408; stopping still drains; adding
   a bank for 160 s survives. Memory per connection is measured on a release build, and 256 changed if it is over 1 MB.
2. **Places.** The limiter and the class argument on every route, the tools included, and
   sign-in's 2; 16 database connections; every class measured on a release build and on a small board. *Accepted
   when* a route without a class fails to compile and one missing from the table fails a test; 64 reports from one token leave another's `getMe` under 100 ms on CI; dropped
   requests, panics and time limits give every place back.
3. **Refusals.** The codes, words, page, tool result, log line, OpenAPI document and `docs/agent-usage.md`. *Accepted
   when* every refusal with a `retry_after` is shown to have written nothing, and the 408 and 503 are told apart.
4. **Sign-in.** Sealed ceremonies, with a security review. *Accepted when* 1,000 sign-ins begun by
   others during the prompt don't stop a member, and every variation of attack 3 is refused.
5. **Normal use, replayed.** A test that sends the busiest recorded agent run (16 calls, 5 side by side, its writes
   included) at its real length, three of them at once, beside the app's opening with its held question once that
   exists, and 500 creates one after the other. *Accepted when* nothing is refused and no wait passes 1 s, but for the
   creates, which take about 40 s. The recording is reduced to tool names, order and overlap: no answers.
6. **CofferKit** waits as §8 says. *Accepted when* a refused write with `retry_after` is sent again and done once.

Steps 1 and 4 come first and depend on nothing. Steps 2 and 3 ship in one release.

## Sources, read 2026-12-24
1. hyper 1.13.1, `server/conn/http1.rs` and `proto/h1/conn.rs`; axum 0.8.9, `serve/mod.rs`, and [`axum::serve`](https://docs.rs/axum/latest/axum/fn.serve.html): "doesn't support any configuration".
2. OWASP API Security Top 10, 2023: [API4, resource consumption](https://api-security.owasp.org/editions/2023/en/0xa4-unrestricted-resource-consumption), [API6, sensitive flows](https://api-security.owasp.org/editions/2023/en/0xa6-unrestricted-access-to-sensitive-business-flows). OWASP, [Denial of Service Cheat Sheet](https://cheatsheetseries.owasp.org/cheatsheets/Denial_of_Service_Cheat_Sheet.html). OWASP, [Authentication Cheat Sheet](https://cheatsheetseries.owasp.org/cheatsheets/Authentication_Cheat_Sheet.html).
3. Vaultwarden, [`.env.template`](https://raw.githubusercontent.com/dani-garcia/vaultwarden/main/.env.template) on its main branch.
4. Home Assistant, [HTTP integration](https://www.home-assistant.io/integrations/http/). Home Assistant forum, search results only, for example [this thread](https://community.home-assistant.io/t/ip-ban-with-docker-and-nginx-reverse-proxy/400968).
5. Actual, [pull request 7707](https://github.com/actualbudget/actual/pull/7707), merged 2026-05-04, and `sync-server/src/app.ts` on its master branch. Immich, discussions [21165](https://github.com/immich-app/immich/discussions/21165) and [3243](https://github.com/immich-app/immich/discussions/3243), search results only. Whether it has one now wasn't checked.
6. [draft-ietf-httpapi-ratelimit-headers-12](https://datatracker.ietf.org/doc/html/draft-ietf-httpapi-ratelimit-headers-12). [RFC 6585](https://datatracker.ietf.org/doc/html/rfc6585), §4 and §7.2: answering 429 to a flood costs resources too.
7. SQLite, [Write-Ahead Logging](https://sqlite.org/wal.html).
8. Model Context Protocol, [Streamable HTTP](https://modelcontextprotocol.io/specification/draft/basic/transports/streamable-http), draft.

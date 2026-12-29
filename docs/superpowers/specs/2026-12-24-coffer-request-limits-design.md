# coffer — limits on every endpoint

Status: proposed 2026-12-24, rewritten the same day after a cold review. Nothing here is built.

## 1. The short version
- **Each token or browser session gets places, not a quota.** 8 of its requests run and 24 more wait. Only a 33rd at
  once, or one that waited 25 seconds, is refused.
- **Reports share a small number of places,** so one agent can't slow everyone down with them.
- **Writes wait in one fair line** that holds no database connection. Today each waiting write holds one of 10.
- **Connections that go silent end,** and at most 256 exist. A body has 20 seconds to arrive.
- **A refusal says whether anything was done,** in a field a program can read.
- **Nothing to configure, and no request is refused for its address.** The private network stays the only supported
  place for coffer: use a VPN. A flood is for a firewall.

**Left out:** a pace per second, sealed sign-in state, a count of connections per address and an HTTP loop of our own.

## 2. What hurts today
The first two were measured on a laptop with a **debug build** and 20,001 transactions: proportions, not promises. The
others are read from the code.
- **Reports side by side.** One token sent 64: another token's `getMe` took 5.8 s. With 8 it took 3 ms.
- **Connections that stay.** 400 sent nothing, or half a request. None was closed in the 48 s watched.
- **A write that waits for SQLite's lock holds a database connection,** for up to 15 s (`Store::begin_as`). Ten waiting
  writes leave none for reading, signing in or `/healthz`.
- **Checking a credential can be such a write.** Once a minute it records when the token or session was last used. After
  a quiet minute, 5 calls side by side can each start one, and each can wait 15 s behind a sync.

## 3. Places
### 3.1 Every permit
**A credential** is a token, a browser session or, later, an app session. Not the member, so a person's runaway agent
doesn't slow that person's phone. "Work" is the task that does what was asked.

| Permit | How many | Taken | Owner | Given back |
|---|---|---|---|---|
| Connection | 256 in all | Before accepting | The connection's stream | When the stream is dropped |
| Entry | 32 per credential | Once the credential is checked. **Never waited for:** none free is a refusal | The request, then the work | When the work ends |
| Statement place | 1 per member, whatever they are signed in with, and 2 in all | Once the member may import, **before the body is read**. Waits, 10 s at most | The work | When the work ends |
| Write turn | 1 per credential | After the body. Waits | The work | When the work ends |
| Report share | The server's report places less one, at least 1, per credential | After the write turn. Waits | The work | When the work ends |
| Running place | 8 per credential | After those two. Waits | The work | When the work ends |
| Report place | Processor cores less one, from 2 to 3, in all | Last. Waits | The work | When the work ends |
| Provider place | 4 for claiming setup tokens, 4 for other changes, as today | In the handler, before the provider is asked. Waits | The task that outlives the request, as today | When that task ends |
| Write line | 1 in all, in `Store` | At each write transaction, before a connection | The transaction | Once it is committed or rolled back |

- **The order is fixed, so two requests can't wait for each other.** The work itself waits only for a provider place,
  the write line and a database connection, and none of their holders waits for a permit above them in the table.
- **Places that wait don't block the rest.** At most 1 write and 2 reports of a credential can hold or wait in its 8
  running places, so 5 stay for plain reads, unless the credential also runs rules by hand.
- **The permits are one guard, kept with the task that does the work** (`places.rs`: a task-local value, so no handler
  can forget to pass it on). Work that starts a task of its own takes the guard along: every MCP tool, the provider work in `Outliving`, a rule's run (§5),
  and freeing the idempotency key of a create that failed or was dropped, which waits in the write line too. So places come back when the work
  really stops, not when the client leaves, and on a panic or an abort too.

### 3.2 One deadline for all waiting
**25 seconds, set once, when the body has arrived.** The write turn, report share, running place, report place and
provider place all wait against it. It replaces the 10 s a provider place had of its own, and the 25 s
of a rule's run. For `/mcp` too it starts there, before the call is parsed. **No place is taken past it,** even one that
is free by then. **Whoever had to wait is looked up again before it runs:** a token ended, or a member disabled,
meanwhile gets nothing. A body that took more than **1 second** to arrive is such a wait, on `/mcp` before anything is
answered. Most bodies come with their head, so a normal request is looked up once, and one that isn't slow can be
answered a second at most after its token ended.

Why 25: a write behind a sync may wait 15 s for the lock, and the credential's next write waits for that one's turn. It
must not be refused before the first has had its 15 s and done its work. If the lock is held longer than that, the
first write itself fails, as it does today.

**The statement place comes before the body,** so its wait can't be under a deadline that begins after it. It has 10 s of
its own, never more than the 25, and what it took is taken off them: a request still waits 25 s in all. The body's own
20 s begin when coffer first asks for the body, so the wait for this place uses none of them.

**The write line is not under this deadline.** It keeps the 15 s and the error a wait for the lock has now. SQLite's own
15 s stay behind it for other processes, such as `coffer rebuild-net-worth`: only then can the two add up to 30.

### 3.3 Database connections: 10 are enough
| Who | At most, at the same time |
|---|---|
| Writing: requests, syncs, jobs and sign-ins together | 1, by the write line |
| Reports | 3 |
| Background loops reading: sync worker, its ticker, rates, the net worth table | 4 |
| Checking credentials, starting a sign-in, plain reads, `/healthz` | The other 2 or more, for a few milliseconds each |

- **Recording a last use waits in the write line for 1 second at most,** holding no connection. If its turn hasn't
  come, the request goes on and the next one tries again. After the wait, recorded or not, the credential and its
  member are read again. The second is the wait in line, not SQLite's own behind another process.
- **Finishing a sign-in is a write** and waits in line like any other, up to the 15 s. Its page and challenge don't.
- **A write whose request is gone keeps its turn and its connection** until SQLite has answered and rolled back, so
  cancelled ones can't use the connections up.
- **The assumption:** no request holds two connections at once. None was found in the code read for this, which isn't
  all of it. Step 1 tests it, and fixes what it finds.

## 4. Connections
A wrapper around the listener that `axum::serve` already accepts (`axum::serve::Listener`). The present way of stopping
stays as it is, with its 160 s.
- **At most 256.** The wrapper takes a permit, then accepts. Past 256, new connections wait in the system's queue, and
  one `WARN` every 5 minutes says so. The number is a judgement: a browser opens 6. Step 2 measures the memory.
- **Silence ends a connection after 5 minutes** without a byte read or written. This covers idle connections and an
  answer nobody reads. **A request being worked on is not silence,** however long it takes: ending its connection would
  drop its work, and a long rule run on a small machine may pass 5 minutes.
- **A head has 30 seconds** to arrive whole: from when the connection opened for its first request, and from the first
  byte for a later one. So a connection that was answered and waits keeps its 5 minutes, which a proxy needs. The time
  counts only while coffer waits for the client to send: a slow reader of an answer isn't cut, and its next head's 30
  seconds start after the answer. hyper's own limit would end idle connections too, and `axum::serve` doesn't offer it.
  The start of a head sent along with the request before it, or just after a refused body, isn't timed until its next
  byte, and waits out the 5 minutes of silence if none comes.
- **At most 64 KiB are read before a request is complete,** then the connection ends. hyper alone would keep about
  400 KiB of a head. A connection can hold more of a half-sent head, 192 KiB at worst before the allocator's overhead:
  one read holding a refused request and nearly 64 KiB of the next head, one more read taken for the rest of that body,
  then the 64 KiB counted. That is 48 MiB for all 256.
- **A body has 20 seconds,** counted from when coffer first waits for it, in a layer that puts the deadline on the body.
  After that a 408. The size limits stay, and so does the 413. The body is still read where it was, after the credential
  is checked and before the handler runs, so a stranger can't have bodies kept in memory. Step 6 takes its places after
  that read. A body past its deadline is refused even if its last part is there at that moment, and every answer to a late
  one closes the connection.
- **Stopping ends at once every connection that asks nothing,** one with half a head included, which hyper would leave
  open for the whole 160 s. Every request that reached a handler finishes and is answered. So a client that doesn't read
  a large answer, one that needs no credential included, can make a stop take the whole 160 s.

**What it doesn't stop:** one stranger who holds all 256 places, cheaply: a whole small request, such as `/healthz`, every
few minutes on each connection keeps it, and so does opening it again when it ends, reading an answer one byte every few
minutes, or a slow body every 20 seconds where no credential is needed. Members can't get in and `/healthz` fails while
that lasts. Only a limit per client or a firewall stops it, and section 1 leaves the first out. A flood.

A proxy should end its own idle connections before 5 minutes, or it may send on one coffer is closing.
`docs/configuration.md` gets that sentence and this one: "Keep coffer on a private network or behind a VPN. It ends
connections that go silent, but it can't stop a flood: that is for a firewall."

## 5. What happened to my request

| Outcome | What a client sees | What it may do by itself |
|---|---|---|
| **Not started** | A problem with `outcome: "not_started"` | Send the same again |
| **Done** | The normal answer | Nothing |
| **Unknown, or partly done** | `outcome: "unknown"`, or no answer at all | Send a write again **only with its idempotency key**; otherwise read first |

- **A problem without `outcome` is an ordinary refusal,** such as a 404 or a 422.
- **`retry_after` is only timing.** It never says that nothing was done, and no client may take it to.
- **`not_started` is about the change asked for.** coffer may still have recorded that the token was used, or reserved
  an idempotency key and given it back. A read may always be sent again.
- **It is set by name, never guessed:** no entry, no place in time, a late body, no provider place, and
  `sync_rate_limited`. "Too many passkey prompts" doesn't get it: adding a passkey may have stored its prompt by then.
- **`unknown` is set on every 5xx of a write** that isn't `not_started`, and on a tool that ran out of time. A rule's
  run or its taking back (below) says it on any refusal or failure after it had changed something, a 401, 403 or 404
  included, with the status and code unchanged.

The new refusals: a 33rd request at once is a 429 `rate_limited` (new code) with `retry_after` 1; no place within 25 s
is a 503 `busy` with 5; a late body is a 408 `request_timeout` (new code). All three are `not_started`. The `detail` and
the error page say it in words: "Nothing was done. This token already has 32 requests in progress. Wait for some to
finish, then send this again." Or: "Your change may have been made. Look before you try again."

**What no time limit may drop.** The API and pages get no limit on running work: dropping it frees little and creates
unknown outcomes. Two kinds need more, since a client may leave or its connection end:

- **Work that commits in steps.** `applyRule` and `undoRule`, with their pages, commit 100 rows at a time. They move to
  a task that runs to its end, still asking before each batch whether the actor may, as now. Stopping the server ends
  them between batches or rolls one back; running again carries on. At most 4 go on at once. Another waits its turn,
  first come first served, within the 25 s of §3.2 and holding no connection and no write turn, since an agent may
  send 6 side by side: only then is it a `not_started` 503. Adding, reconnecting and removing a connection
  already run to their end. So do syncs and the net worth table, which no request owns.
- **Secrets shown once.** Creating a token (`POST /account/tokens`), an invite (`/admin/invites`) and a re-enroll link
  (`/admin/members/{id}/reenroll`). They commit, then draw the page, so everything the page needs is read **before** the
  commit and a failed read creates nothing. An answer lost on the way still leaves a live secret nobody saw. A token
  is listed and can be ended; a link works once and expires, and a new one can be made.

Every tool today is one transaction, its key's reservation apart, so its 30 s limit drops neither kind.

## 6. MCP's deadlines
The 45 s a request had would be less than what it holds. The parts now add up to **80 s:** the body 20, waiting for
places 25, the tool 30 from its start as today, and 5 to answer.

- A tool takes the class of the operation it calls, from the same credential's places as the API. The 16 tools at once
  for everybody go away.
- The call waits for the places and hands them to the tool's own task, which ends when the client leaves or the call is
  dropped. Whether the client left is looked at before a place is taken, and by the task before the tool begins, so a
  client that is gone never gets its tool started.
- The instructions gain: "If a refusal has `outcome` `not_started`, nothing was done: wait `retry_after` seconds and make
  the same call again. If it is `unknown`, read before you repeat a change."

## 7. Every route in a class
The class is an argument of the function that adds a route, one for each method, and axum's own function is refused by a
lint elsewhere in the server's library. A test names every route under its class and compares that with the server, the
OpenAPI document (97 operations) and the tools. The size of a body is a separate setting, since a tool that only reads
still arrives in a POST.

| Class | Takes, after the entry |
|---|---|
| **Read** | A running place |
| **Report** | A report share, a running place, a report place |
| **Write** | The write turn, a running place |
| **Write with a report** | The write turn and everything a Report takes |
| **Long** | A running place. Not the write turn: each batch waits in the write line, and other writes go between |
| **Provider** | A provider place, where it changes a connection. No running place, since it may wait minutes for a bank |
| **Per tool** | `/mcp` alone: nothing of its own beyond the entry, and each call of a tool takes its operation's class |
| **Held read** | `/changes` alone: what a Read takes whenever it reads, and nothing while it waits for a change, not even an entry |
| **Open** | Not even an entry |

`importStatement`, `previewStatementImport`, `undoStatementImport` and `previewUndoStatementImport` also take a statement
place, before their body and everything in the table. That is said where the route is added
(`ApiRouter::op_on_statement`, `op_with_statement`), as the size of a body is.

A **GET is Read and anything else Write**, but for these:

| Class | API operations | Pages |
|---|---|---|
| Report | `getAgentActivity` (it counts the audit log's entries of up to 92 days), `getBuckets`, `getCashProjection`, `getComing`, `getForecast`, `whatIfForecast` (a POST), `getFreeMoney`, `getFuture`, `getNeedsALook`, `getNetWorth`, `getPlanVsActual`, `getSpending`, `getSpendingComparison`, `listBillNames` (it counts the words of a year's payments), `listBills` (it compares the open bills with the payments since), `listBuyers` (it groups every purchase that names a buyer), `previewStatementImport` (a POST) and `getStatementImport` (they compare a file with up to 20,000 entries of the card, or 25,000), `previewUndoStatementImport` (it works out which purchases would go), `dryRunRule` | GET `/`, `/forecast`, `/net-worth`, `/plan`, `/rules/{id}` |
| Write with a report | `createCover`: it works out the month's buckets under the write lock. `answerBills` and `undoBillAnswer`: they work out the bills under it. `setBuyer`: it looks for the name among those of every purchase that names a buyer, under it. `importStatement` and `undoStatementImport`: they work out under it what the file adds, or what goes | none |
| Long | `applyRule`, `undoRule` | POST `/rules/{id}/apply`, `/rules/{id}/undo` |
| Provider, with a place | `createSimpleFinConnection`, `reconnectSimpleFin`, `removeConnection` | POST `/connections/simplefin`, `/connections/{id}/simplefin/reconnect`, `/connections/{id}/remove`, Plaid's exchange and `/connections/{id}/plaid/reconnected` |
| Provider, without | none | GET `/connections/plaid/new`, `/connections/{id}/plaid/reconnect`: they ask Plaid for a link token, under Plaid's budget |
| Per tool | none | POST `/mcp` |
| Held read | `getChanges` | none |
| Open | `getOpenApi`, `getServer`, `createAppSession`, `endAppSession` | `/login`, `/auth/login/*`, `/app/sign-in`, `/auth/app/*`, `/setup/*`, `/invite/*`, `/auth/enroll/*`, `/logout`, `/healthz`, `/static/*`, `/favicon.ico`, `/browser-reports` |

- **Open isn't free.** `/login` reads the household's look, `/healthz` asks the database, signing in and out write.
  They are bounded by the 256 connections. Signing out, the app's (`endAppSession`) too, is there because ending
  access must never be refused. `createAppSession` takes no credential, being how the app signs in, and `getServer`
  answers a fixed text without one.
- **Settling a bill from the forecast page and changing a rule on its page are Writes.** Both answer with a redirect or
  a short error page, and compute no report: the page they lead to is a GET of its own.
- **`syncConnection` and `/connections/{id}/forget` are Writes:** neither asks a provider.
- **`HEAD`** has the class of its GET. An unknown path or method is Open and its body isn't read.
- **`/mcp`** takes an entry once the token is checked. Connecting and listing tools take nothing more.
- **The app's held question** (`/changes`) may wait 25 seconds, so while it waits it must not take a place from its
  credential's other requests, nor count among those running in the log. But one credential asking it again and again
  must not take the database from the others. So its handler takes an entry and a running place before it reads, gives
  both back whole before each wait, and takes new ones, with a new 25 seconds to wait for them, to check the credential
  on waking and for the last read. Each time it can be refused as any other request: 429 with 32 in progress, 503
  without a place in time. Those that wait have a limit of their own, 4 per credential and 32 in all, past which a
  question is answered at once.

**Signing in** is being built apart from this (branch `sign-in-places`): pending sign-ins stay in memory, a stranger's no
longer push out a member's, and the OpenAPI document is built once. Nothing here depends on it.

## 8. What to expect in normal use
Step 3 measured it: the app's opening has 7 requests running at once, an agent 5 and sometimes 6, and at most 1 waits to
write. With 8 running places none of them waits for one, and none should be refused:

- **An agent with 5 calls side by side:** none waits for another, but its writes go one after the other. Three
  such agents meet only in the report places, the write line and the database.
- **The app opening with 5 reports:** 2 run on a machine of 4 cores or more, 1 on a smaller one. The others wait.
- **A script that creates 5,000 transactions one by one:** no pace holds it back.
- **Anyone writing during a sync** waits until the sync commits that account.
How long these waits last on a small machine is not known. Step 3 measures it.

**In operation:** the log says at most every 5 minutes how many requests were refused of each kind and which
credential's id was refused most, never an address. A credential's record in memory goes when nothing of it runs or
waits, and strangers can't create one. Durations use `tokio`'s clock, not the household's.

## 9. Steps, one pull request each
1. **The write line.** The line in `Store`, and recording a last use only if its turn comes within a second. *Accepted when*, with the
   lock held for 3 s and 12 writes waiting, a read and `/healthz` answer before it is let go (today they don't); and
   every API operation and tool passes on a pool of **one** connection, which hangs if any needs two.
2. **Connections and bodies.** §4. *Accepted when* an idle connection, half a header and an unread answer are closed at
   the limit; an answer that takes 200 s still arrives; the 257th connection
   waits and gets in when one ends; a trickled body gets the 408 and writes nothing; stopping drains as today. It
   passes through a real proxy that keeps connections. Memory for each connection is measured on a release build.
3. **A baseline.** On a release build and the smallest machine we support: the busiest recorded agent run, three at
   once, the app's opening, 500 creates and a sync, together. It records waiting and running apart, the pool, the lock
   and peak memory. *Accepted when* it runs on every pull request with made-up data and fails when any normal request is
   refused or fails. The replay is an approximation: its times are made up.
4. **Outcomes.** The `outcome` field on today's refusals and failures, the rule runs in a task of their own, the
   once-shown pages read first, the docs, MCP's instructions. *Accepted when* every `not_started` is shown to have left
   the change unmade; a rule run whose client leaves after two batches still ends; a failed read creates no token.
5. **Classes.** The argument, the lint and the census test, with no change in behaviour. *Accepted when* a route without
   a class doesn't compile, and one missing from the table fails the test.
6. **Places.** §3 and §6, with their refusals. The layer that takes the entry checks the credential once and hands the
   actor on, as `/mcp` does today. Security review. *Accepted when*, while 64 reports from one token are held, another's
   `getMe` and a report of its own are answered (what is held says it, not a clock); a second write waits behind one that waits 14 s for the lock, and both are
   done; every permit comes back after the client leaves, an abort, a panic and a time limit, but **not before** provider
   work or a rule run has ended; the baseline of step 3 still passes with nothing refused.
7. **CofferKit,** the Swift library, follows §5. *Accepted when* it sends a `not_started` write again, and never one
   that has only a `retry_after`.

Steps 1 to 4 are each useful alone. Step 6 needs 1, 4 and 5, and its numbers are checked against step 3 before it merges.
`docs/threat-model.md` changes with steps 2 and 6: it says today that bodies have no time limit and that one token can
take all 16 tools.

**What stays possible:** an agent with the right to can still do harm slowly, which areas, the audit log and ending its
token are for. A member with many tokens has as many shares; making one takes a passkey, so an agent can't.

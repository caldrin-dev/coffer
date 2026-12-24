# coffer: accounts that are sent to it

Date: 2026-12-24. Status: proposed; the owner's decisions are in §12. Bead cof-fr60.4. Written against 0.5.0.
It extends §6.2 and §8.4 of the [main design](2026-10-30-coffer-design.md) and builds on the app sign-in of
`2026-12-24-coffer-app-api-design.md` (on its own branch), called "the app design" here.

## 1. What is being built

coffer fetches from banks. Apple Card can't be fetched: its data is on an iPhone. Two things bring it in:

- **A statement file.** Tap Share on the exported statement in Wallet, pick coffer, see "42 entries, 3 new". Done.
  A browser or an agent can send the same file. This comes first.
- **The phone.** The app reads Wallet with Apple's FinanceKit and sends what changed, with nothing to tap.

Both end in the function that applies a bank's answer today (`SyncService::apply`), so account binding, matching, the
duplicate questions, rules and audit are the ones there are. Only how the answer arrives is new.

## 2. What is known about Apple's side

**D** is documented by Apple, **R** is reported by others and not checked by us, **U** is unknown.

| | Fact |
|---|---|
| D | FinanceKit gives Apple Card, Apple Cash and Savings in the US from iOS 17.4, "excluding participants using Apple Card Family" [1]. **A participant's own phone can't send the card.** An owner's can |
| D | The person picks the accounts and, for each, the earliest day the app may see, and can change both later in Settings [2] |
| D | A transaction's id is "unique per device" [2]. **The same purchase has another id on another phone** |
| D | History gives inserted, updated and deleted records and a new token. An old token can stop working (`historyTokenInvalid`); the app then reads everything again [2][3] |
| D | Amounts are positive with a credit or debit mark. On a card, a balance marked debit is owed [2]. Statuses: authorized, pending, booked, rejected, memo. No field says who made a purchase [3] |
| D | From iOS 26 an extension can be woken when the data changes [3] |
| D | A statement in Wallet has two buttons: *Download PDF Statement*, and *Export Transactions*, which asks for a format. *Export Transactions* under Statements takes a start and an end date. So does card.apple.com [4] |
| R | The formats are CSV, OFX, QFX and QBO; only CSV on iPad [5] |
| R | CSV columns: `Transaction Date`, `Clearing Date`, `Description`, `Merchant`, `Category`, `Type`, `Amount (USD)`, `Purchased By`. Month first, charges positive, types Purchase, Payment, Credit, Debit, **no id**. OFX has ids. One of the two sources says it never saw a real file [6] |
| R | One app saw balance marks the other way round on one device, then said that one device proves little [7] |
| R | Chase takes the card over about two years after January 2026; whether card numbers change isn't said [8] |
| U | The file's name and type as shared; whether an export holds pending charges; if its dates follow the phone's time zone; if OFX ids are the same in two exports |
| U | If narrowing the earliest day reports older purchases as deleted; if ids survive a reinstall; if a hold keeps its id when it books; how installments show; if data can be read while the phone is locked; what Wallet shows once Chase takes over |

The owner reports that in other apps the second person's purchases do show from the owner's phone, which fits the
first line. Where an unknown matters, the rule below is chosen to be safe either way.

## 3. The source

**It is a connection,** as a bank is: an owner, a label, provider accounts to bind, runs, and a removal that keeps what
posted. Two kinds join `ProviderKind`: `statement` and `apple_wallet`. The `provider` column has no CHECK, for this.

- Each kind is *fetched* or *sent*. A sent one isn't in `ProviderRegistry`, implements no `Provider` and holds no
  credentials. The scheduler already passes over a kind that isn't registered. Asking one to sync is a 409, "coffer
  can't ask this source; it sends by itself". Replacing the server key leaves it alone.
- **One connection per phone,** because ids are per phone. Two phones, or a phone and files, are then two providers of
  one account, which §8.4 already handles.
- **One connection per card and family of file** (CSV; or OFX, QFX and QBO), since the two may word one purchase
  differently. Whoever sticks to one format never sees a second.

| | Statement file | Phone |
|---|---|---|
| Create the connection | Whoever may add a bank: `write`, every account, every area | A member, from the app only |
| Send to it | The same, or a token with `write` on that account and the new area `import` | The app of the member who made it. **Never an agent** |
| Undo an import | A person; an agent only its own | Not applicable |

**The new area, `import`, is "Bring in statement files".** `sync` won't do: tokens hold it today for "Ask for a sync", and
would suddenly be able to write purchases.

**Never accepted from a source:** a category, note, review, assignee or link; a coffer id; a change to another
connection's records; a date more than a day ahead; the deletion of a booked purchase (§5.3); text as an instruction.

## 4. A statement, shared from Wallet

### 4.1 What the person sees

1. In Wallet: the statement, *Export Transactions*, *CSV*, then coffer in the share sheet.
2. **The first time only,** one question: "Apple Card, 42 entries, 1 to 30 November. Which account is it?" It offers a
   new account "Apple Card" and the open credit cards in that currency, one that a phone already feeds first.
3. "42 entries, 3 new", with **Undo** and **Show them**. From the second statement on, this is all there is.

| Shared | Answer |
|---|---|
| CSV, OFX, QFX, QBO | Taken. The app suggests CSV: it is the one reported to say who bought |
| The PDF statement | "That is the PDF. In Wallet, tap Export Transactions instead, then CSV." The extension accepts PDFs only to say this. Reading one means guessing at a layout, where a wrong guess is a wrong amount, and PDF readers are a classic way in for hostile files |
| Any other file | "coffer doesn't know this file", with the missing column if it is nearly right |
| Anything, with the server out of reach | "Nothing was sent. Share it again when your server can be reached." The app keeps no copy |

### 4.2 Who reads the file

**The server.** One reader serves the app, the browser and agents, and is fixed without an App Store release. The
sender only turns bytes into text: UTF-8, else Windows-1252, which older OFX uses.

- **Recognised by content,** never by name or type: a CSV by its header, an OFX by its `OFX` element. Columns are found
  by name in any order; extra ones are ignored; a missing one refuses the file.
- **Limits:** 2 MiB, 10,000 records, 4 KiB a field, 400 days. A family's year is about 300 KB. The route gets its own body
  limit, since the API's is 256 KiB. The MCP tool stays under that one, enough for several months.
- **Hostile input.** CSV by the `csv` crate. OFX by a small scanner of our own that knows a dozen tags, since OFX 1 isn't
  XML: linear time, no recursion, no entities but the five standard ones and numeric ones. A file with `<!DOCTYPE` or
  `<!ENTITY` is refused.
- **All or nothing.** An amount or date that can't be read refuses the file, naming the line and never its content.
  Unlike a bank's answer, a file can be sent again.
- **The file isn't kept,** in the database, on disk, in a log or in an error. The records stay, as with a bank. An
  `Idempotency-Key` keeps its usual keyed digest of the request for 24 hours. A card number in an OFX is cut to its last four digits as it is read.

### 4.3 What a line becomes

| In the file | In coffer |
|---|---|
| Clearing date (OFX `DTPOSTED`) | The day it posted |
| Transaction date (OFX `DTUSER`) | The day it was made. Both are calendar days as written, never shifted by a zone |
| `Amount (USD)`, charges positive | The amount with its sign turned, currency from the header. OFX `TRNAMT` as it is, currency from `CURDEF` |
| Description; Merchant (OFX `NAME`) | Description; payee |
| `Purchased By` | Who made it (§6). `Category` is left out: coffer's rules and people file purchases |
| No clearing date | Not final: left out and counted, "2 not final yet". The next file has them |

**The sign is checked, not assumed.** If payments don't have the opposite sign to most purchases, or an OFX's `DEBIT` and
`CREDIT` contradict its amounts, the file is refused. A silent flip would turn a month's spending into income.
**No balance is taken from a file** until a real OFX shows its sign and day; CSV has none. A person can record one.

### 4.4 The same purchase, or two alike

A line has no id we can trust, so coffer makes one, within the card's connection. OFX's own isn't used unless two real
exports show it is stable.

> **Id = both dates + amount + description + "the nth such line in this file".**

- **Inside one file every line counts.** Two coffees of 4.50 at one shop on one day are the 1st and the 2nd. Both are kept.
- **Between files, the nth is the nth.** The same file again, or one that overlaps, gives the same ids: nothing is new.

| Case | What happens |
|---|---|
| Same file twice; an answer lost and the file sent again | Every id is known (M1). Nothing changes |
| October shared after November | October's lines are new; November isn't touched |
| Exported at noon with one coffee, again next day with both | The 1st is known, the 2nd is new |
| A later file has fewer such lines | Nothing is removed: a file never takes a booked purchase away |
| Apple rewords a description | If exactly one new line and one missing record share both dates and the amount, the line names that record as the one it replaces (M2). With several, M8 asks |
| Apple moves a date | A new id. M8 asks "is this the same?" if this file covers the old day and leaves the old record out |

The description is the raw one with its spaces evened out. Merchant, type, category and purchaser stay out of the id, since
Apple may tidy them later. They only order alike lines, so that each keeps its purchaser.

**One change to matching: an answer that has an end.** Today an answer covers "from a day on"; a file covers a stretch.
`Coverage` gets `Listing { from, until }`, and a record counts as left out only if *both* its days lie inside. Without
the end, October shared after November would raise questions about early November's purchases. A CSV doesn't say its
range, so it is the first to last day found in it, for each of the two dates. The account's `heard_to` becomes the latest
`until`, which is also how M8 knows a source that lists by stretches.

### 4.5 Knowing the account

- **OFX** has the card's last four digits: they are the provider account's id.
- **CSV names no card.** With one CSV connection, that one is meant. With several, the one whose stored records the file
  repeats, at least 5 of them over 2 days. Otherwise coffer asks.
- **A wrong card is caught** when the file has at least 5 entries in days an earlier one covered and repeats fewer than half
  of the known ones there: "This doesn't look like the card you shared before. Which account is it?" Without any overlap
  it can't be: a second card's first file goes into the first card, and Undo is for that.

While coffer asks, it stores nothing. The app holds the text and sends it again with the answer.

### 4.6 Undoing an import

It takes out what only this import lists; a record another import also lists stays. What becomes of the transactions is
decided as for an unbind (`Plan` in `unbinding.rs`): one that only this record fed and nobody worked on is deleted; one
somebody worked on stays, flagged; one the phone or a bank also reports stays with that. When something was worked on, the
preview is shown first. Sharing the file again brings the entries back. The account stays, and so does a text that the
import updated on a record already known.

## 5. The phone

### 5.1 What it sends

One batch at a time, for one or more accounts. Each says what it is, its balance, the earliest purchase the app can see
now (`visible_from`), and one of:

- **`changes`:** new or changed records, and the ids Wallet deleted.
- **`listing`:** everything between two days. Sent at first, after `historyTokenInvalid`, when the visible days change,
  and when the server asks. A long history goes as one listing per year, newest first.

The app sends Apple's own words and the server translates, so that a mistake there is fixed on the server. Days come from
Apple's instants in the household's zone, as for other providers.

| Apple says | coffer |
|---|---|
| `authorized`, `pending`; `booked` | Pending; posted |
| `rejected`; `memo` | As if deleted; left out and counted |
| Debit or credit, on a transaction or a balance | Negative or positive, for cards and savings alike. A card that owes 300 is −300 |
| Both balances | The booked one, with its instant. An older one never replaces a newer (`judge_reported`) |

### 5.2 Nothing lost and nothing twice

Each batch has an `id`, and names in `after` the batch accepted before it. The server keeps the last accepted id in
`provider_state`, where a fetched source keeps its cursor. Apple's token never leaves the phone. The app writes the batch
and its new token to disk before sending, and moves on only when the server accepts.

| What happens | Result |
|---|---|
| `after` is the last accepted | Applied. The last id moves once every account is stored |
| `id` is the last accepted (the answer was lost) | "Already have it". Nothing is done |
| Anything else | 409 `batch_out_of_order`. The app sends listings again; known ids change nothing |
| Cut short on the way | Not valid JSON: nothing is applied |
| One account fails to store | The others are stored, the id doesn't move. Sent again, those change nothing |
| Two phones send one card | Two connections, paired one for one (M3 to M7). The app says "Ada's phone already sends this card" and leaves it off unless asked: a second one gains little and can raise questions |
| A new phone, or a reinstall that lost its place | A new connection. "Does this phone take over from Ada's old phone?" binds its accounts to the same ones, waits until the first listings are stored, then removes the old connection |
| Ids change though the app stayed | A listing brings new ids and leaves the old out: M8 joins them all, or asks |

A new phone's history has other ids and the same days, amounts and descriptions, so M3 pairs it one for one with what is
there. Categories, notes and links belong to coffer's transaction, not to the record.

### 5.3 What "deleted" may do

Narrowing the visible days, or unticking an account, may come as deletions. So a deletion is believed only as far as the
phone can vouch for it:

| Deleted record | Dated on or after `visible_from` | Dated before |
|---|---|---|
| Pending | Goes as when a bank withdraws a hold: the purchase is deleted, or kept and flagged if someone worked on it | The record goes; the purchase stays, flagged. If it comes back or books, it joins again |
| Booked | The record goes; the purchase stays, flagged `source_removed`, for a person to delete. More than 20 in a batch are all ignored, and the connection says so | Ignored |

A listing never says that a booked purchase is gone, and ends only holds of days it covers. Access switched off entirely
removes nothing: the app reports it, and the connection says "Wallet no longer shares this card with coffer".

### 5.4 When it sends

When the app is opened, and in the background when iOS wakes the extension, hourly at best. The app's token can't be read
while the phone is locked, and the app design (§5.4) has no background work. This adds it, with **a send-only key**:

- It belongs to the app session and ends with it, at the same moment. It is one more hash in that row. An agent token won't
  do: it can read, it outlives the app session, and only a browser session can make one.
- It is accepted by two operations: a batch to its member's own phone connection, and a statement for a connection that
  exists. It gets counts back. It can't read a figure, choose an account, undo or remove anything.
- It can be read after the phone's first unlock, never on another device.

The share extension uses it too, so a normal share needs no Face ID; the first one's question and Undo do. If Wallet's data
can't be read while locked, sending waits for the next unlock.

## 6. Kinds of entries

- **Pending against booked:** M1 when the id stays, M3 or M4 (a tip) when it changes. A file's entry joins the phone's
  posted record, or a hold that hasn't booked yet, by M3.
- **Refunds** are money in on the day they post, never tied to the purchase by themselves.
- **Card payments** are money in on the card and out of the bank. coffer suggests the pair within 5 days and a person or
  agent confirms, as for every card today (T2). A rule can file them as transfers.
- **Interest and fees** are spending on the card, filed by a rule.
- **Installments:** coffer takes what Apple lists and works nothing out. If a real card shows both the full price and each
  month's part, they need a rule of their own before step 8 ships.
- **Who made it:** `purchased_by`, a nullable text on the source record, up to 100 characters. The transaction serves it
  from whichever of its records has one, so a statement adds names to purchases the phone brought. The phone can't know them.
- **Apple Cash and Savings** are more accounts on Apple's sheet: `checking` and `savings`. No other code.

## 7. Moving to another source

The order is always: connect the new one, bind it to the same account, look, then remove the old one.

- **From file to phone:** the phone's first listing pairs with the file's purchases. Later statements stay useful for the
  names and as a check: "42 entries, 0 new" says that nothing is missing.
- **From phone to a bank feed from Chase,** if there is one: the same, as two providers of one account are matched today.
  Removing the phone ends its open holds, so remove it once the feed shows them.
- **If Wallet shows the card as a new account after the change,** it is "a bank account under a new id" (§8.4): unbind the
  old one keeping its history, bind the new one. The app offers this when a card appears as another disappears.
- **Where two sources meet,** §8.4's known limit holds: two alike purchases within 4 days, one known only to each side, can
  join. The count comes right when either side reports its missing one.

**By hand meanwhile.** An account fed only by files may take purchases entered by hand, since a statement comes a month
late; the statement then asks about them (M9). So `is_linked` in the store passes over `statement` connections.

## 8. The API

| Operation | Who | MCP tool |
|---|---|---|
| `POST /api/v1/statement-imports` (`importStatement`) | §3 | `import_statement` |
| `GET /api/v1/statement-imports` (`listStatementImports`) | `transactions` on the account | `list_statement_imports` |
| `GET .../{import}/undo-preview`, `POST .../{import}/undo` | §3 | None, as for unbinding |
| `POST /api/v1/connections/apple-wallet` (`createWalletConnection`) | The app | None |
| `POST /api/v1/connections/{id}/batches` (`sendBatch`) | The app, or its send-only key | None |

Binding, creating an account, unbinding and removing are the operations there are.

```json
POST /api/v1/statement-imports        Idempotency-Key: <a new one for each share>
{ "content": "Transaction Date,Clearing Date,…" }
200 { "status": "choose_account", "format": "apple_card_csv", "listed": 42,
      "from": "2026-11-01", "until": "2026-11-30", "suggested": ["<account>"] }

{ "content": "…", "into": { "new_account": { "name": "Apple Card" } } }    or "account", or "connection"
200 { "status": "imported", "import": "<run>", "account": "<account>", "listed": 42, "new": 3,
      "already_there": 38, "joined": 1, "not_final": 0, "possible_duplicates": 0 }

POST /api/v1/connections/{id}/batches
{ "id": "<uuid>", "after": "<uuid or null>", "accounts": [ {
    "id": "<uuid>", "name": "Apple Card", "type": "liability", "currency": "USD", "visible_from": "2026-01-03T17:20:00Z",
    "balance": { "amount": "300.00", "mark": "debit", "kind": "booked", "at": "2026-12-24T08:00:00Z" },
    "changes": { "deleted": ["<uuid>"], "records": [ {
        "id": "<uuid>", "amount": "4.50", "mark": "debit", "status": "booked", "type": "point_of_sale",
        "made_at": "…", "posted_at": "…", "description": "…", "merchant": "…" } ] } } ] }
200 { "status": "applied", "new": 1, "changed": 0, "ignored_deletions": 0 }
```

`joined` are purchases another source had brought. A retry with the same key gets the first answer, so a lost answer doesn't
turn "3 new" into "0 new"; the question's answer is a new request with a new key. Amounts are decimal text, never JSON
numbers. A batch holds 5,000 records and 2 MiB at most.

| New in the store | Why nothing there will do |
|---|---|
| `sync_runs`: triggers `file` and `sent`, the days covered, `listed`, `created`, `undone_at` | An import is a run. Its counts are a sentence today, which can't be listed |
| Table `import_records` (run, source record), for files only | Undo must know every import that lists a record. A column on the record holds one |
| `transaction_sources.purchased_by` | `memo` is written only by the record that owns the imported fields |
| App session: the send-only key's hash | §5.4 |

A run is opened for the actor and audited (`statement.import`, `wallet.batch`), then applied as the server's own work, as with
a requested sync. A batch that changes nothing only moves the connection's last success, and makes no run.

**What the connections list shows and says.** `delivery` is `fetched` or `sent`, and `next_sync_at` is `null` for a sent one.

- Phone: "Ada's phone, sent today 08:10". After 3 days: "Nothing from Ada's phone since Monday. Open coffer on it while
  your server can be reached."
- Files: "Statements, up to 30 November", the latest imports each with Undo, and gaps of 10 days or more: "No statement
  covers 1 to 28 February." Shorter ones may be days without entries. 35 days after the last one ends: "December's
  statement may be ready in Wallet." Neither is said while a phone feeds the account.
- A file button that does what the share does, for a computer.

## 9. Attacks

| Attack | What stops it, and what doesn't |
|---|---|
| A stolen send-only key | It reads nothing. It can invent purchases on that member's card and withdraw holds, but not delete a booked purchase. Ending the app session ends it. The run lists what it brought, to be deleted by hand once the connection is removed |
| A stolen app token | It can already enter purchases as the member. New: undoing an import, which is audited and repaired by sharing the file again |
| An agent invents a statement | Only with `import` and `write` on that account. Its imports carry its name, and Undo takes each out. It can't send as a phone or undo a person's import |
| An agent is handed a doctored file | coffer can't tell. The statement's total in Wallet is the check |
| Oversized or endless input | §4.2 and §8. In 24 hours at most 200 batches and 50,000 records a connection, and 60 imports a member. One runs at a time; another gets a 409 to retry |
| Merchant names as code or orders | Sanitized as any bank text (`Description::from_provider`), shown as plain text, never in a log. The import tool answers with counts and no text from the file |

## 10. Left out

Reading the PDF (§4.1). Other banks' files: each CSV needs its own reader, and OFX signs differ between banks, so only Apple
Card's is taken at first. Plaid: it would read the same data on the same phone. Notifications: the app design has none.

## 11. Steps

**Before step 1, no code:** the owner exports one month as CSV and as OFX, each twice a day apart, and one date range that
ends today. An agent notes their shape, which corrects §2 and §4 first. The files stay out of the repository; the tests
use made-up ones of the same shape. Each step is one pull request with a security review.

| | What | Accepted when |
|---|---|---|
| 1 | The two readers, pure functions, no I/O | Files of the real shape read exactly; wrong signs, missing columns, entities and oversize are refused; generated garbage neither panics nor slows them |
| 2 | Sent sources: `delivery`, `Coverage::Listing`, runs that start with their data, `import_records`, `purchased_by` | Every row of §4.4 is a test, alone and beside a bank on the same account. 10,000 lines of one amount and day stay within the time limit. No bank test changes |
| 3 | `importStatement`, the account question, the `import` area, the MCP tools | An unknown file asks once and never again. The same file twice, an overlap, an older month and a lost answer leave what is there as it was. A token without the area is refused |
| 4 | Undo and its preview | Import then undo leaves transactions, splits and flags as before; of two overlapping imports only the undone one's own entries go |
| 5 | The Connections page: file button, imports, the words of §8 | A statement goes in from a browser on staging, end to end |
| 6 | The send-only key, and the app's share extension (app repository) | After app sign-in ships. On a real phone: share, one question, "42 new"; share again, "0 new"; the PDF is explained. The key is refused everywhere else |
| 7 | `createWalletConnection`, `sendBatch` | Every row of §5.1 to §5.3 is a test, with batches repeated, swapped and cut |
| 8 | The app reads FinanceKit and sends | Needs Apple's entitlement. After two weeks on a real card a statement brings 0 new, and the balance equals Wallet's, sign included |
| 9 | Taking over from an old phone, or from a card under a new id | Every category, note and link stays in place, and no question is asked |

## 12. Decisions for the owner

1. **May coffer send from your phone while it is locked?** It needs a second key on the phone, less protected than the one
   you open with Face ID. Whoever stole it could add false purchases to that card but see nothing. Without it, purchases
   arrive only when you open the app. *Recommended: yes.*
2. **When Wallet stops listing a purchase that was final, what should coffer do?** Keep it with a mark, for you to delete,
   or delete it at once. Keeping can leave a wrong purchase in the totals until you look. Deleting could lose real ones if
   Apple reports a changed setting as deletions. *Recommended: keep it with a mark.*
3. **Should the name on a statement also assign the purchase to that person?** coffer will show "Purchased by" either way.
   Assigning needs you to match each name to a member once, and works only for months whose statement you share.
   *Recommended: only show it at first.*
4. **May agents bring in statement files?** Handy if one already handles your files. It could also bring in a false one,
   which you would undo with one tap. *Recommended: yes, but only an agent you give that right to; none has it today.*

## Sources

Apple: [1] [Get started](https://developer.apple.com/financekit/), [2] [WWDC24 talk](https://developer.apple.com/videos/play/wwdc2024/2023/),
[3] [reference](https://developer.apple.com/documentation/financekit), [4] [statements and exports](https://support.apple.com/en-us/102284).
Others: [5] [MacRumors](https://www.macrumors.com/how-to/export-apple-card-data-to-spreadsheet/), [Apple Community](https://discussions.apple.com/thread/251275807);
[6] notes of [one project](https://github.com/dflippojr/financial-planner/issues/14) and [another](https://github.com/sildani/financial-scraper/issues/67), which says its own are unchecked;
[7] [a bug report](https://github.com/MattFaz/actuali/issues/678); [8] [MacRumors on Chase](https://www.macrumors.com/2026/01/07/jpmorgan-chase-apple-card-takeover/).

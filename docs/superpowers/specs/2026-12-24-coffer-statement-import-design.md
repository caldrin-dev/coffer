# coffer: bringing in an Apple Card statement

Date: 2026-12-24. Status: proposed. Bead cof-fr60.4. Written against 0.5.0. It extends §6.2 and §8.4 of the
[main design](2026-10-30-coffer-design.md); M1 to M9 are the matching rules there. The phone reading Wallet by itself is
[another design](2026-12-24-coffer-pushed-sources-design.md), not ready to build.

## 1. What is being built

Apple Card has no bank feed coffer can fetch, but Wallet exports its transactions as a file. A signed-in person gives
coffer that file, first on the Connections page, later from the iPhone's share sheet. coffer shows which card it will go
to, the days and the count. One tap adds what is missing. The same file again adds nothing, and an import can be undone.

**One promise holds it together: a file only adds, joins or asks.** It never removes, retires or changes a record that is
there, so a short, old or odd file can't damage it. **Left out:** OFX, QFX, QBO and PDF; other banks' files; agents, MCP
and token rights; balances, which the CSV doesn't have; guessing that one line replaces another.

## 2. The file

### 2.1 Layout: awaiting a real export

**Step 1 can't be finished before the owner provides one real export.** Only its layout enters the repository. The columns
below are [reported by others](https://github.com/dflippojr/financial-planner/issues/14), not checked.

| Column | Use | To confirm |
|---|---|---|
| `Transaction Date` | The day it was made | Form (month first?), whose time zone |
| `Clearing Date` | The day it posted. Empty: not final. The line is counted, not stored, so a file never brings an open hold | Whether it is ever empty |
| `Description`, `Merchant` | Description, payee | |
| `Type` | Only checks the sign | The full list of words |
| `Amount (USD)` | Amount, and the currency from the header | Sign, separators, zero |
| `Purchased By` | Tells twins apart (§4) and is the record's memo, "Purchased by Ada" (§11) | Whether it is always there |
| `Category` | Ignored: rules and people file purchases | |

**Type and sign: AWAITING THE REAL EXPORT. Nothing in this table may be guessed by a builder.**

| Type | Sign in the file | In coffer |
|---|---|---|
| *from the export* | *from the export* | *money out or money in* |

The rule that uses it is settled: **a type that isn't in the table, or a sign other than the table's for that type,
refuses the whole file.** So does a zero amount, until a real export shows one. Each row is judged alone. A word Apple
adds later costs one refused file and a line in the table, never a purchase counted as income.

### 2.2 Reading it

- One pure function in the server, for the page and the app: text in, lines or an error out.
- UTF-8, with or without a byte order mark. CSV by the `csv` crate, a new dependency. Columns are found by their exact
  names, in any order; unknown ones are ignored. A missing or repeated known one (a second `Amount (…)` is a repeat)
  refuses the file, as does a row with another number of fields than the header.
- Refused: an amount that isn't exact in minor units, another currency than the account's, a date that doesn't exist or is
  more than a day after the household's today, a file without a single final line.
- **What can't be stored whole refuses the file,** rather than being cut: control characters, an empty description or one
  over 500 characters, a merchant over 200, a purchaser over 100, any other field over 1,000.
- **Decoded text:** 1 MiB, 5,000 lines, 32 columns. A family's year is about 3,000 lines.
- **On the wire:** 3 MiB and 64 KiB, on these routes only, since JSON can triple a text. Other routes keep 256 KiB.

**Errors hold a fixed code, a column name from the table above and a line number. Never a value, never the parser's own
message.** Codes: `not_text`, `too_large`, `not_this_file`, `missing_column`, `repeated_column`, `uneven_row`, `bad_date`,
`bad_amount`, `unknown_type`, `sign_disagrees`, `bad_text`, `nothing_final`, `wrong_currency`. The text goes in no log,
trace or browser report, and the pages stay out of `PAGES` in `http/browser_reports/fields.rs`. **The file isn't kept.**
Its records are, and their descriptions enter the audit log as every bank's do, where an undo doesn't erase them.

## 3. What the person sees

### 3.1 The page

"Add a statement" on Connections opens a page with a file button. After choosing the file:

> **Add to Apple Card?** 42 entries, 1 to 30 November 2026. 38 are already there. 2 are not final yet and will be in a
> later file. Card: **Apple Card** ▾ **[ Add 2 entries ]**

- **The card is preselected**: the account of the latest import that wasn't undone. Before any import: a new account named
  "Apple Card", a credit card in the file's currency. The list also has every open credit card in that currency, and
  another choice shows the numbers for that one.
- **The file never proves which card it is,** so the name is always shown and the tap always asked for. One hint, when the
  account has statement entries on this file's days and the file repeats none: "None of these entries is in Apple Card,
  which has others on the same days. Is it the right card?"
- With everything there, the button says **Done**. It records the import too, so undoing another keeps what this one lists.
- Then the receipt, at its own address: "1 added to Apple Card. 1 matched a purchase another source had brought. 1 to
  check." with **Show them** and **Undo**. "To check" leads to today's review queue.

The confirm page carries the text in its form, escaped, since the server keeps nothing in between. The forms are
`multipart/form-data` (an axum feature not on today), without a script, with the checks every page's form has.

### 3.2 The share sheet, later

In Wallet: the statement, *Export Transactions*, *CSV*, coffer. The sheet shows the same card, days and counts, and one
button; then the receipt with Undo. The app holds the text until it has a receipt. If the answer is lost it says "coffer
didn't answer. It may have been added. **Try again**", which is safe (§5.2). A PDF gets "That is the PDF. In Wallet,
choose Export Transactions, then CSV."

## 4. Which lines are already there

A line has no id. What could identify it is its **print**: transaction date, clearing date, signed amount and currency,
description with its spaces evened out, purchaser (empty when there is none). Not merchant, type or category: Apple may
tidy them later.

> **A file with n lines of one print guarantees at least n such records in this account.** With m there, it adds n − m, or none.

**In the store:** the record's id is `s1:` and the hex of a 32-byte BLAKE3 digest over a version, the print's fields, each
with its length, and a number from 1 to n: 67 characters whatever the description. Lines of one print are identical in all
that counts, so *which* is number 2 has no meaning, and their order in the file can't matter.

**Why it holds.** Each import lists numbers 1 to nᵢ of a print, so after any imports, in any order, those there are 1 to
the largest nᵢ. For each print, then: the same file twice changes nothing; the order of files doesn't matter; undoing one
leaves 1 to the largest of the others, without a hole; and if each file is true, coffer never holds more than there were,
and holds them all once one file lists them all.

| Case | Result |
|---|---|
| One file, two coffees of 4.50, same shop, days and buyer | Two records |
| The same file again, or one that overlaps | 0 new |
| At noon one coffee has cleared; the next day's file has both | The second is added. The first keeps its note |
| At noon only Bea's; the next file has Ada's, sorted first, then Bea's | Two prints. Ada's is added, Bea's note stays on Bea's |
| A file with one, after a file with two; October after November | What is there stays |
| A file lists one twin, another file the other, with nothing to tell them apart | One record: **coffer can't know** |

**That last case, honestly.** Twins share both dates, so a file made after both cleared lists both. It takes two files that
each miss a different one. coffer then says "already there" about the second. Whoever sees two in Wallet and one in coffer
exports that day again, and the missing one is added. "0 new" never means that nothing is missing; no text claims it.

### 4.1 When Apple changes a line

Another date, wording or buyer is another print, so the line is added, the old record stays, and the purchase would count
twice in silence. So coffer asks. After an import, each record it created is compared with the **records of this account's
statements that this file doesn't list**. A question comes up, by the existing `ask`, when:

- the same signed amount, and clearing dates at most 4 days apart;
- **exactly one** of transaction date, clearing date, description and purchaser differs (as stored);
- nobody told the two apart, and neither is in such a question already. They are paired one for one, fewest days first.
- Both count until someone answers. A file that lists both ends the question: they are two.

| Case | Asked? |
|---|---|
| Clearing date moved from 30 November to 1 December, or a new wording, in the next file or a later one | Yes. Many at once are as many questions, and the page showed "0 already there" first |
| Each day's coffee at one shop, in files that meet on the 5th | No: both dates differ. Two days that cleared together, split between files, are asked about |
| A café and a bakery, same amount and days, each in another partial file | Yes, and the answer is "two purchases" |
| Two of the four changed, a date by more than 4 days, or the amount | **No.** It counts twice until someone sees it and undoes the older import |

## 5. What happens on "Add"

### 5.1 Where it is stored

- **One connection per account that takes statements,** provider `statement`, with one provider account, always bound. It
  isn't in `ProviderRegistry`, so the scheduler passes over it, and has no credentials (optional in `NewConnection` then).
- Syncing, binding, unbinding, dismissing, renewing or removing it is a 409 that says to undo its imports instead: one
  way out, one set of rules. A connection without imports isn't shown.
- `is_linked` (`store/accounts.rs`) passes over it: an account fed only by files still takes purchases entered by hand,
  since a statement comes late. The import then asks about them (M9).

### 5.2 One transaction

Parse first, outside the write lock, one file at a time. Then, in one `Store::begin_for(actor)`:

1. Check the rights again with the account as it is now. A closed account, or another currency, is refused.
2. **The same content in the same account:** if an import of it is active, answer its receipt and stop. No
   `Idempotency-Key` is taken: the content is the key, and it doesn't expire. Its digest is BLAKE3 over the text without
   byte order mark and with line ends made `\n`, since a browser's form changes them.
3. **The same content for a new account:** if the active import of it created its account, answer that receipt, so a lost
   answer never makes a second account. Active in any other account: 409 `conflict`, "This file is already in <name>.
   Undo that import first."
4. Create the account if asked (`Ledger::insert_account`), and the connection the first time.
5. Lines whose id is known are handed on **as they are stored**, so that only `last_seen_at` moves. The others are new.
6. `apply_account_batch` with `Coverage::Delta`: rules, M3 to M7, M9 and the audit are those there are. Then §4.1.
7. Write the import, one membership row for each line that is final, and the receipt. Audit `statement.import` by the person.
8. If a record was skipped, or the counts don't add up, roll everything back and answer 500. It is a bug, not a file.
   Whatever fails, nothing is left. After an undo the same content is a new import.

**The counts:** `listed = new + already_there + joined + not_final`, each line in one. `new` made a transaction
(`created`), `joined` went into another source's (`attached`). `to_check`, the questions raised, is beside the sum.

### 5.3 Why it claims no coverage

A file doesn't say which days it is complete for. `Delta` already means "nothing vanishes unless named", and an import
names nothing. So `Listing`, ranges and gaps are cut. Checked rule by rule (M7 goes by record, not coverage):

| Rule | With `Delta` |
|---|---|
| Vanished holds; last heard; missing days | None is reached. Statements have no open holds, and `heard_to` is never set |
| M8, a posted record under a new id | Stays silent: it covers no day (`Covers::Held`, empty), nor does it join a whole renaming (`covered_from` is `None`). §4.1 takes its place, with a narrower test that needs no coverage |
| Two records of one connection are two purchases | **Needs a change.** `listed_by_windows` reads `heard_to`. Left alone, it says a statement never lists a purchase twice: the questions of §4.1 would be dropped at once and merging refused. It must also be true for provider `statement`, and get a name that says so. The rest of `side_by_side.rs` then fits: what no file listed together may be one purchase; what the last one listed together is two |

### 5.4 With another source on the same card

The lines join a bank's or a phone's purchases by M3 to M5, and theirs join the lines, one for one, with these limits:

- A line may join a hold that hasn't posted at the bank. The transaction then is posted and shows the line's day and
  texts, since the first to post owns those (§8.4), also once the bank posts it. That is the one thing a file changes on a
  transaction, never what a person wrote.
- Two alike purchases within 4 days, one known only to each side, join into one. When either side reports the missing
  one, it is added. Under M5 the same goes for one amount at two shops.
- Dates more than 4 days apart, or an amount changed by a tip, count twice with no question.
- A line never joins a purchase entered by hand: M9 asks. `joined` is a match, not a certainty, so it is counted apart.

## 6. Undo

**What goes:** the records this import lists that no other active import lists, whichever import first brought them. It is
worked out again under the write lock, from today's transactions, never from what the import did then.

| The transaction, without those records | What happens |
|---|---|
| Has none left, one was all it had, and nobody worked on it | Deleted |
| Has none left, and someone worked on it, merged several there, or a held bank record waits to return | Kept, flagged `source_removed`. It can be deleted by hand, or sharing the file again joins it (M3) |
| Has none left, and was entered by hand | Goes back to what the person entered (`return_to_person`) |
| Has another record | Stays, showing what its owner now says |

- **The preview** says each number: "Undo removes 2 purchases. 1 stays because you added a note." It carries a `plan`, a
  digest of each transaction and its outcome, that the undo must send back. If anything moved between, 409 `conflict`.
- **Not `Plan` of `unbinding.rs` as it is:** that one takes a whole provider account and holds its records for the next
  bind. Here records are chosen one by one and deleted for good. The steps after it (`delete_untouched`,
  `leave_to_others`, `look_again_without`) are shared, taking a set of record ids. One difference: when another statement
  record stays in a merged transaction, the owner is the same, so `handed_over` finds nothing, yet the owner's latest
  record must be shown.
- **Not restored:** a new account stays, empty; questions and answers about a record that went are gone; what a person
  merged stays merged; a hold that a line had made posted stays posted, with the line's texts, until its bank posts it;
  the audit log keeps its entries. The preview says so: "The account and anything you merged stay as they are."

## 7. The store

| New | Why nothing there will do |
|---|---|
| Table `statement_imports`: id, provider account, member, `content_digest` (32 bytes), first and last clearing day, the four counts and `to_check`, `created_account`, `imported_at`, `undone_at`, `undone_by`. Unique on provider account and digest where `undone_at` is null | `sync_runs` has its counts in a sentence and three triggers under a CHECK, and is worked off by the scheduler. `idempotency_keys` belong to a credential and expire after 24 hours; a receipt mustn't |
| Table `statement_import_records`: import, source record, both a key, `ON DELETE CASCADE` on the record. An undo deletes its import's rows | A purchase can be listed by many imports, and a column on the record holds one |

## 8. The API

Pages come first (§10). These operations ship with the app's sign-in: today `/api/v1` takes agent tokens only, and agents
are refused here. The pages use the same service and rights: a new `Action::ImportStatements`, `SessionWithScope(Write)`
in `policy.rs`, which no token meets, "everything" included, and write access to every account, as for a bind. The app
session is to be admitted by name. No MCP tool, no area. The preview can't split `to_add` into new and joined: that takes
the write lock.

| Operation | |
|---|---|
| `POST /api/v1/statement-imports/preview` (`previewStatementImport`) | Writes nothing. Without `account`, it counts for the suggested one |
| `POST /api/v1/statement-imports` (`importStatement`) | 201, or 200 with the first receipt, counts of that day included. `into` is always required |
| `GET /api/v1/statement-imports` (`listStatementImports`), `GET .../{id}` | Receipts, newest first |
| `GET .../{id}/undo-preview`, `POST .../{id}/undo` | §6. The undo sends the preview's `plan`. An import already undone answers its receipt |

```json
POST /api/v1/statement-imports/preview    { "content": "Transaction Date,…", "account": null }
200 { "from": "2026-11-01", "until": "2026-11-30", "listed": 42, "already_there": 38, "to_add": 2, "not_final": 2,
      "currency": "USD", "suggested": { "account": "<id>", "name": "Apple Card" }, "looks_like_another": false }
POST /api/v1/statement-imports            { "content": "…", "into": { "account": "<id>" } }
                                     or   { "content": "…", "into": { "new_account": { "name": "Apple Card" } } }
201 { "id": "<id>", "account": "<id>", "from": "2026-11-01", "until": "2026-11-30", "listed": 42, "new": 1,
      "already_there": 38, "joined": 1, "not_final": 2, "to_check": 1, "imported_at": "…", "undone_at": null }
422 { "code": "statement_refused", "reason": "sign_disagrees", "column": "Amount", "line": 17, … }
GET .../{id}/undo-preview   200 { "plan": "…", "removed": 2, "kept": 1, "returned_to_person": 0, "left_to_another": 1 }
```

## 9. Attacks

| Attack | What stops it, and what doesn't |
|---|---|
| A doctored file, given to a person | **Nothing can tell.** The page shows days and count; Undo takes it out; the statement's total in Wallet is the check |
| An agent told to import one; another site posting the form | Refused as an agent, whatever its rights; the same-origin checks of every form |
| Huge or hostile text | Limits checked while reading, one file at a time, linear time, all before the write lock |
| A merchant's name as an order to an agent; a stolen session | Plain text, as from any bank; it can already enter and delete purchases, and imports and undos are audited |

## 10. Steps, each one pull request, 2 to 5 with a security review

| | What | Accepted when |
|---|---|---|
| 0 | *No code:* the owner's export; its layout fills §2.1 | Each "to confirm" has an answer, and both tables hold no guess |
| 1 | The reader and the print, pure functions | A made-up file of the real layout reads exactly. Each code of §2.2 has a test, and no error holds a value. Generated garbage neither panics nor slows it. Each row of §4's table is a test on prints; so are any order and any repeat of generated files |
| 2 | Tables, provider `statement`, preview and import in the service, §4.1, the `listed_by_windows` change | The tables of §4 and §4.1 hold, alone and with a bank on the account. A failure injected at each write leaves nothing. A lost answer, then another try, gives one import and one account. 5,000 lines of one print stay in the test's time limit. No bank test changes |
| 3 | Undo and its preview | Each row of §6 is a test. Import X and Y, then Y and Z, merge X and Y, let a bank join, undo the first: only X's record goes. Import then undo leaves transactions as before, less what §6 says isn't restored. A stale plan is refused |
| 4 | The pages: choose, confirm, receipt, imports with Undo on Connections | On staging: a file goes in from a browser, again with nothing new, and out |
| 5 | The API of §8 | After the app's sign-in ships. An agent token with `everything` gets a 403 from each operation, reads included |
| 6 | The share extension (the app's repository) | On a real phone: share, one tap, receipt; again, "all already there"; with the network cut after sending, "Try again" shows the first receipt |

## 11. For the owner

**Needed: one real export,** as CSV, of a month with a payment and, if possible, a refund. Only its layout is kept.

**One decision: should the buyer's name show on each purchase?** Shown, the household sees it, and so does every agent that
can read the card. Hidden, it still tells identical purchases apart, but whoever is asked about two that differ only there
can't see why, and the record needs a column of its own for it. *Recommended: show it.*

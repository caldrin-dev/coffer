# coffer: bringing in an Apple Card statement

Date: 2026-12-24. Status: proposed. Bead cof-fr60.4. Written against 0.5.0. It extends §6.2 and §8.4 of the
[main design](2026-10-30-coffer-design.md); M9 is that section's rule for purchases entered by hand.

## 1. What is being built

Apple Card has no bank feed coffer can fetch, but Wallet exports its transactions as a file. On the iPhone, a person
shares that file with coffer, which shows the card it will go to, the days and the count. One tap adds what is missing.
The same file again adds nothing, and an import can be undone.

- **An account fed by statements is fed by nothing else,** except purchases entered by hand, which M9 asks about.
- **A file only adds. It never removes a purchase,** and changes one only when the person says a line replaces it (§5).
- **Later:** a statement and a bank or phone feed on one account; web pages; other banks' files; agents. No PDF, no OFX.

## 2. The file

### 2.1 Layout

**The two tables below wait for one real export from the owner.** The columns are
[reported by others](https://github.com/dflippojr/financial-planner/issues/14), not checked. Column names, the date form
and the type table are one value, the *layout*, handed to a reader that knows no Apple name, so that another bank's CSV
can be a second layout later (cof-c25r).

| Column | Use | To confirm |
|---|---|---|
| `Transaction Date` | The day it was made | Form (month first?), whose time zone |
| `Clearing Date` | The day it posted. Empty: not final, so the line is counted and not stored | Whether it is ever empty |
| `Description`, `Merchant` | Description, payee | |
| `Type` | Only checks the sign | The full list of words |
| `Amount (USD)` | Amount, and the currency from the header | Sign, separators, zero |
| `Purchased By` | Part of the line's print (§3), and the record's `buyer` (§10) | Whether it is always there |
| `Category` | Ignored: rules and people file purchases | |

| Type | Sign in the file | In coffer |
|---|---|---|
| *from the export* | *from the export* | *money out or money in* |

**Nobody guesses a row of the second table.** A type that isn't in it, or another sign than the table's, refuses the whole
file: a word Apple adds later costs one refused file, never a purchase counted as income.

### 2.2 The reader

A pure function, in `crates/server/src/statement/`: the text, a layout and the household's today in; the currency and the
lines, or the first error, out. The text may start with one byte order mark (a second is `not_text`), and the `csv` crate
(new) splits it. A field that opens with a quote must close it, at its end. A quote inside a field that didn't open with one
is an ordinary character (`12" PIZZA`): nothing is lost, and refusing a month of purchases for it would help nobody. Columns
are found by exact name in any order; unknown ones are ignored. An amount is an optional `-`, 1 to 12 digits and, if there
is a point, exactly the currency's decimals. What can't be stored whole refuses the file, rather than being cut.

Characters that show nothing (Unicode format characters, such as a zero-width space or a text direction mark) are removed
from the description, merchant and buyer, as from other text a provider sends. Surrounding whitespace is then trimmed, and
a description with nothing left counts as empty. Lengths count what is left.

| Refused | Code |
|---|---|
| Not UTF-8, or not CSV | `not_text` |
| Over 1 MiB, 5,000 lines or 32 columns | `too_large` |
| No known column; one missing; one twice (`Amount (USD)` and `Amount (EUR)`); a row with fewer or more fields than the header | `not_this_file`, `missing_column`, `repeated_column`, `uneven_row` |
| 30 February; an empty transaction date; a day later than tomorrow | `bad_date` |
| Final lines whose earliest and latest dates, of either kind, are more than 400 days apart | `too_long` |
| `12.5`, `1e3`, `0.00`, 13 digits | `bad_amount` |
| A type not in the table; a purchase of 12.00 with a refund's sign | `unknown_type`, `sign_disagrees` |
| A control character; an empty description or one over 500 characters; a merchant over 200, a buyer over 100 | `bad_text` |
| Not one final line | `nothing_final` |

**An error holds its code, a column name of the layout and a line number. Never a value, never the parser's message.** The
text is neither logged nor kept. Its records are, and the audit log has their descriptions and buyers even after an undo.

## 3. Which lines are already there

A line has no id. Its **print** is: transaction date, clearing date, signed amount in minor units, currency, description
in one Unicode form (NFC, so that an accented letter written in one piece or two is the same) with runs of spaces made
one, and buyer the same way (empty when there is none). The stored text stays as read. Not merchant, type or category,
which Apple may tidy later. The print's digest is BLAKE3 over a version and these fields, each after its length. A record's
id is `s1:<digest in hex>:<number>`, where the number fits 32 bits: 78 characters at most.

> **For a print the file lists n times, with m records of it there: the import lists the n lowest-numbered of them. If m is
> less than n, it first adds n − m, numbered on from the highest there.**

**A record is *listed* while an import that wasn't undone lists it.** Only one that isn't is ever removed (§6).

**Why it holds, for any order of imports, undos, merges and deletions.** For one print:

1. *What each import lists is the lowest-numbered records there.* True when it is made. A later import adds only above.
   So all listed records come before all that aren't, and removing one that isn't listed leaves this true.
2. *An import leaves the larger of m and n.* Everything else adds none. So if each file is true, coffer never holds more
   records of a print than there were purchases, and holds them all once one file lists them all.
3. *An undo leaves the most that any other import lists, and what is kept for a person.* This follows from 1.
4. *Merging and un-merging* only move records between purchases.

| Files and actions, coffees of 4.50 with one print | Records |
|---|---|
| A file with 2; the same again; another with 1 | 2, then 2, then 2 |
| A with 1, then B with 2; undo A, or undo B | 2; or 1 |
| A with 2, a note on number 2; undo A; import B with 1 | 1 kept, then **1**: number 2 is the one B lists |
| The same, then C with 2; undo C | 2 (numbers 2 and 3), then 1 |
| A with 2, a note on number 2; B with 1; undo A; the person deletes the kept one | 2, 2, 2, then 1 |
| Ada's 4.50 and Bea's 4.50, all else the same | 1 each: two prints, so a note on Ada's never becomes Bea's |
| One file lists one twin, another file the other | 1: **coffer can't know**. A new export of those days, with both, adds the other |

## 4. What the person sees

> **Add to Apple Card?** 42 entries, 1 to 30 November 2026. 38 are already there. 2 are not final yet and will be in a
> later file. Card: **Apple Card** ▾ **[ Add 2 entries ]**

- **The card is preselected:** the account of the latest import that wasn't undone, among the open ones in the file's
  currency; before any, a new credit card account named "Apple Card". The list has every open credit card in the file's currency that takes statements.
- **The file never proves which card it is,** so its name is always shown and the tap always asked for. One hint, when the
  account has statement entries on the file's days and the file lists none: "Apple Card has others. Is it the right card?"
- **Lines another card already holds are told:** "Old card has 2 of these entries."
- Then the receipt: "2 added to Apple Card. 1 to check.", with **Show them** and **Undo**. If the answer is lost, "coffer
  didn't answer. It may have been added. **Try again**", which is safe (§7).

## 5. When Apple changes a line

A line with another date, wording, buyer or amount is another print. Added beside the old one, the purchase counts twice.
**So the person is told before the tap, once per file:**

> **12 entries look like changed versions of ones already there.** [ Show them ] Replacing them adds 9.00 to your spending.
> Keeping both adds 1,304.00. **( Replace the old ones )  ( Keep both )**

Nothing is preselected, and the import waits for the choice. It covers them all: for a mix, keep both and merge the few
that are one. Each new line is compared with the account's statement purchases of which this file lists no record. Same
direction, clearing dates at most 4 days apart, and **two of transaction date, description and amount agree**. If the
purchase's clearing date is outside the file's first and last, where the file had no reason to list it, those two must be
the transaction date and the amount. They are paired one for one: those agreeing on all three first; then those of the same
buyer, then those that name nobody, then any other; then the fewest days apart; then in file order.

**Where nothing says which is whose and a person's work is on one of the purchases, the preview asks.** Ada's two purchases
of 12.00 are alike, one has a note, and the file has one line of 14.40: the preview shows the line with both purchases, and
to replace, the person says which it is, or neither. It asks nothing when each purchase would get the same line whichever
way. "Keep both" needs no answer.

**Replace** puts the new record in the old purchase, which then shows the new line. Its note and category stay. The old
record stays too, so the old file adds nothing when it comes again, undoing the new import brings the old amount back, and
un-merging takes the two apart. **Keep both** adds the line as any other. Neither is asked again: the line is then there.

| There, then the new file | Shown? Spending if replaced, if both kept |
|---|---|
| 1,250.00 `ACME ONLINE` cleared 30 Nov; the December file has `ACME STORE`, 1 Dec, made the same day | Yes. 1,250.00, 2,500.00 |
| 45.00 at a restaurant; the same day and wording at 54.00, with the tip | Yes. 54.00, 99.00 |
| 3,000 lines of 1.00 without a buyer; a new export names one on each | Yes, as **one** choice. 3,000.00, 6,000.00 |
| 4.50 coffees made on 30 Nov and 1 Dec, each in its month's file | No. 9.00 |
| 20.00 at a café and 20.00 at a bakery, made the same day, cleared 30 Nov and 1 Dec, in two files | Yes, wrongly. 20.00, 40.00: "keep both" is right |
| 45.00 `CAFE` becomes 54.00 `CAFE BAR` | **No.** 99.00, until someone sees it and merges the two |

### 5.1 When a file shows that a merge was wrong

Two purchases of 12.00, café and bakery, came in two files, and someone merged them or chose "replace". A third file lists
both: they are two, and coffer counts 12.00 instead of 24.00. Nothing is parted by itself, since a person put them
together. The preview and the receipt say "1 purchase in coffer is two in this file", and link to it, where the existing
un-merge parts them. The receipt works this out when it is read, so it says so until it is done.

**Two statement purchases can't be merged while a record of each is listed by one import.** For the provider `statement`,
`reported_as_two` (`canonical/side_by_side.rs`) goes by that instead of the sighting times. Banks keep their rules.

## 6. Undo

For each purchase with a record that this import lists and no other does, the first row that fits:

| The purchase | What happens |
|---|---|
| A person merged it from two statement purchases | Stays whole, with all its records, over any number of undos: café 12.00 and bakery 12.00, merged, both imports undone, is still one of 12.00 |
| Another of its records is listed | This record goes; it shows the latest left. 45.00 replaced by 54.00, the second import undone: 45.00 |
| Entered by hand as 30.00, then merged with a line | The record goes, and it is the person's again at 30.00, without a buyer (`return_to_person`) |
| Someone worked on it (`is_someones`): a note, a category, a review, a transfer | **Kept, with its record** |
| None of these | Deleted, with its record |

- **A kept purchase keeps its statement record,** buyer included, so its note can't move to another purchase, and the same
  file later finds it "already there". The undone import's receipt lists it. **It can be deleted by hand,** with its records,
  when none of them is listed: one more case in `refusal` (`ledger/transactions/deleting.rs`). A transfer leg is unlinked
  first, as today.
- **The preview** says each number: "Undo removes 2 purchases. 1 stays because someone worked on it." It carries a `plan`, a
  digest of each purchase's revision and outcome, which the undo sends back. If it differs by then: 409 `conflict`.
- An undo is worked out under the write lock, by code of its own. From unbinding it shares only `delete_untouched`, made to
  take the purchases rather than a `Plan`. What a deleted one was asked about with is asked about again (M9).

## 7. What happens on "Add"

**One connection per account that takes statements,** provider `statement`, with one provider account, bound to it. It has
no credentials and isn't in `ProviderRegistry`, so the scheduler passes over it. Connection operations don't show it (404).

| Refused, with 409 | Message |
|---|---|
| Importing into an account that a live bank or phone connection feeds, or with an imported purchase that holds no statement record (a bank fed it before) | "A bank feeds this account, or did. A statement needs an account of its own." |
| A first statement for an account that isn't a credit card. One that took statements goes on taking them, whatever its kind is since | "a statement goes to a credit card account" |
| A file around whose days the account holds over 20,000 records or transactions: all are read, under the write lock in an import | "This account already holds too many entries around the days of this file. Export a file of fewer days." |
| Binding a bank to an account with a statement record | "Statements feed this account. Undo its imports and delete what they kept, or choose another account." |

All are checked under the write lock, in the import and in `bind_in`. Triggers hold the same whatever the code does, but
for the imported purchase of a bank that is gone, which only the import checks. `is_linked` (`store/accounts.rs`) gets one
condition, `provider <> 'statement'`, so purchases can still be entered by hand. No bank's answer changes.

**One import runs at a time.** Another waits up to 10 seconds, then gets a 503 `busy`. The file is read before the write
lock. Then, in one `Store::begin_for(actor)`:

1. Check the rights again.
2. **This operation id is known:** answer its receipt, also when that import was undone or the account closed since. With
   another file: 409.
3. A closed account or another currency is refused. **The same lines are active,** in any account, by a digest over the sorted prints of the final lines. In the chosen
   account: note the operation id, audit `statement.import_known` and answer that receipt. In another, or for a new one: 409, "This file is already in
   <name>. Undo that import first."
4. Compare the preview's `plan`, **a digest of everything the preview showed or relied on**: the account and its name, the
   preselected card, the lines to add, each purchase of §5 with its buyer and the record it shows, the questions of §5, the
   counts and hints, and how many of the file's lines each other card holds. If it differs, 409 `conflict`, and the phone
   shows the new preview. For a new account the digest also holds the accounts that take statements in the file's
   currency: two files previewed before there was a card never make two of them.
5. Create the account if asked (`Ledger::insert_account`), and the connection the first time.
6. Add the missing lines (below). Write the import and what it lists. Audit `statement.import` by the person. Whatever
   fails, nothing is left, as when `listed` isn't `new + already_there + replaced + not_final`: a bug, so a 500.

**Adding doesn't go through `apply_account_batch`,** whose work is to place records among other purchases. A new function in
`sync/apply/` calls the steps it is made of: `Apply::create` for a new line (the purchase, its record, rules and audit),
`Apply::attach` for one that replaces, then `ask_about_entered` (M9) once for them all. A line already there is written
nowhere but in the import's list. `to_check` is how many of the purchases it lists, those already there too, are flagged when the receipt is read.

| Retry | Result |
|---|---|
| 600.00 into a new account, answer lost, someone undoes it, the phone tries again | The receipt, marked undone. No second account, 0.00 |
| The same file shared again after an undo, a new operation | A new import, 600.00 |
| The same file for a second card | 409. 600.00, never 1,200.00 |
| Two overlapping files previewed before there was a card, both added to a new one, one after the other or at once | The first makes the card. The other gets 409 `conflict`, and its new preview proposes that card |

## 8. The store

| New | Why |
|---|---|
| `statement_imports`: id, provider account, member, digest of its lines (unique while not undone), first and last clearing date, the four counts, `imported_at`, `undone_at`, `undone_by` | `sync_runs` keeps its counts in a sentence, and the scheduler works it off |
| `statement_import_records`: import and source record, both the key, `ON DELETE CASCADE` on the record. An undo deletes its import's rows, but for kept purchases | Several imports list one purchase |
| `statement_operations`: member, operation id, import, the first two the key | `idempotency_keys` expire after 24 hours |
| `statement_versions`: a record, the key, `ON DELETE CASCADE` on it, and the line it is a version of. A line that replaces has the line of the record it replaced; a record that a person un-merged gets a new one; every other is its own | A purchase holding records of more than one line was merged by a person, and §6 keeps it whole. Records of one line are a changed purchase, also once an undo took the first of them |
| `transaction_sources.buyer`, `transactions.buyer` and its `buyer_key`, for comparing names | §10. Empty for every other provider until it reads one |

**At most 500,000 rows of `statement_import_records`,** about ten years of a file every day. Then an import is refused with
409, "Undo older imports first": undoing one whose lines a later file has too removes no purchase and frees its rows.

## 9. The API

It ships after the app's sign-in (branch `app-sessions`). `Action::ImportStatements`, `SessionWithScope(Write)` in
`policy.rs`, needs write access to every account, as a bind does. No token meets it, `everything` included; the app's
session is to be admitted there by name. No MCP tool.

- **Rights are checked before the body is read.** Bodies here may be 3 MiB and 64 KiB, since JSON can triple a text; other
  routes keep their limit. Pace and places are the request limits design's (branch `request-limits`).
- **`require_same_origin` passes `/api/` today because it takes bearer tokens only.** If a session in a cookie is ever
  accepted there, its request must carry the public origin, as a page's form does. Built with the first route that does.

A preview can also name a new account (`"into"` as in the import): `null` means the preselected one. A name that can't be an account's is refused there, not only at the import.

Besides the two below, `GET /api/v1/statement-imports` and `GET .../{id}` give receipts, and `GET .../{id}/undo-preview` and
`POST .../{id}/undo` do §6 (an import already undone answers its receipt). `changed` is `replace` or `keep_both`, required
when the preview counted any or has `unclear` ones; with `replace`, `picks` says for each unclear entry which purchase it
replaces, or none. The phone makes `operation` at the tap, and keeps it with the file until it has a receipt or
a refusal.

```json
POST /api/v1/statement-imports/preview    { "content": "Transaction Date,…", "account": null }
200 { "plan": "…", "from": "2026-11-01", "until": "2026-11-30", "currency": "USD", "listed": 42, "already_there": 26,
      "to_add": 14, "not_final": 2, "suggested": { "account": "<id>", "name": "Apple Card" }, "looks_like_another": false,
      "changed": { "count": 12, "replacing_adds_minor": 900, "keeping_adds_minor": 130400, "first": [ … up to 50 ] } }
POST /api/v1/statement-imports    { "operation": "<uuid>", "plan": "…", "content": "…", "changed": "replace",
                                    "into": { "account": "<id>" } }        or  { "new_account": { "name": "Apple Card" } }
201 { "id": "<id>", "account": "<id>", "listed": 42, "new": 2, "replaced": 12, "already_there": 26, "not_final": 2,
      "to_check": 1, "merged_but_two": [], "kept": [], "undone_at": null, … }                    200 for a known one
422 { "code": "statement_refused", "reason": "sign_disagrees", "column": "Amount", "line": 17, … }
```

## 10. For the owner

**Needed: one real export,** as CSV, of a month with a payment and, if possible, a refund. Only its layout is kept.

**The buyer's name is kept as a field of its own, `buyer`,** on the record and the purchase, not in the memo. Somebody says
once which member it is, and past and later purchases show them, unless a person was set by hand:
[who bought it](2026-12-24-coffer-buyers-design.md). The stored assignee doesn't change, so a name alone never makes a
purchase one that someone worked on (§6). Every agent that can read the card's purchases sees the name.

## 11. Steps, each one pull request, 2 to 4 with a security review

| | What | Accepted when |
|---|---|---|
| 1 | The reader and the print (§2.2, §3), pure functions, with a made-up layout in the tests. **Can start now** | Each row of §2.2 is a test, and no error holds a value. Generated garbage neither panics nor takes more than linear time. Equal prints for lines that differ in merchant, type or category, others for each field of the print |
| | *From the owner's export:* Apple's layout, the two tables of §2.1 | A made-up file of the real form reads exactly. Nothing "to confirm" is left |
| 2 | The tables, the `buyer` field, provider `statement`, preview and import (§5, §7) | Each row of §5, §7 and, without undos, §3 is a test. A failure at each write leaves nothing. 5,000 lines of one print, and 5,000 changed ones, into an account with 20,000 purchases, stay in the test's time limit, with the time under the write lock written in the PR. No bank test changes |
| 3 | Undo, its preview, deleting a kept purchase (§6) | Each row of §3 and §6 is a test. Generated orders of import, undo, merge, un-merge and deletion keep the three statements of §3. A stale plan is refused |
| 4 | The API (§9), once the app's sign-in has shipped | An agent token with `everything` gets a 403 from each operation, reads included, before its body is read |
| 5 | The share extension (the app's repository) | On a real phone: share, one tap, receipt; again, all there; the network cut after sending, "Try again" shows the first receipt |

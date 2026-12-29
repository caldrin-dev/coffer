# coffer: bringing in an Apple Card statement

Date: 2026-12-24. Status: proposed. Bead cof-fr60.4. Written against 0.5.0. It extends §6.2 and §8.4 of the
[main design](2026-10-30-coffer-design.md); M9 is that section's rule for purchases entered by hand.

## 1. What is being built

Apple Card has no bank feed coffer can fetch, but Wallet exports its transactions as a file. On the iPhone, a person
shares that file with coffer, which shows the card it will go to, the days and the count. One tap adds what is missing.
The same file again adds nothing, and an import can be undone.

- **An account fed by statements is fed by nothing else,** except purchases entered by hand, which M9 asks about.
- **A file only adds. It never removes a purchase and never changes one** (§5). Nothing is asked but which card it is, the first time.
- **Later:** a statement and a bank or phone feed on one account; web pages; other banks' files; agents. No PDF, no OFX.

## 2. The file

### 2.1 Layout

**Checked on 2026-12-29 against one real export of two months.** Column names, the date form and the type table are one
value, the *layout* (`statement/apple_card.rs`), handed to a reader that knows no Apple name, so that another bank's CSV
can be a second layout later (cof-c25r).

| Column | Use | In the export |
|---|---|---|
| `Transaction Date` | The day it was made | `MM/DD/YYYY`. Nothing says whose time zone |
| `Clearing Date` | The day it posted. Empty: not final, so the line is counted and not stored | Never empty there |
| `Description`, `Merchant` | Description, payee | The merchant is Apple's guess and can name another business |
| `Type` | Only checks the sign | The table below |
| `Amount (USD)` | Amount, and the currency from the header | Two decimals, `-` before money in, no thousands separator |
| `Purchased By` | Part of the line's print (§3), and the record's `buyer` (§10) | A full name on every line, payments too |
| `Category` | Ignored: rules and people file purchases | |

| Type | Sign in the file | In coffer |
|---|---|---|
| `Purchase` | positive | money out |
| `Installment`, a month's part of purchases paid in installments | positive | money out |
| `Debit`, cash back taken back | positive | money out |
| `Other`, a charge Apple gives no better word | positive | money out |
| `Payment` | negative | money in |
| `Credit`, a refund | negative | money in |

**A file lists what was billed.** The full price of a purchase paid in installments isn't beside its parts (the owner,
2026-12-29), so every line counts as it comes and nothing counts twice. Several lines can be the same in every column:
they are as many purchases (§3).

**Nobody guesses a row of the second table.** A type that isn't in it, or another sign than the table's, refuses the whole
file: a word Apple adds later costs one refused file, never a purchase counted as income. The export had no interest, so
its word is still unknown.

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
  If every import there was undone, it is the account of the latest of them, so undoing a file and sharing it again never proposes a second "Apple Card".
- **The file never proves which card it is,** so its name is always shown and the tap always asked for. One hint, when the
  account has statement entries on the file's days and the file lists none: "Apple Card has others. Is it the right card?"
- **Lines another card already holds are told:** "Old card has 2 of these entries."
- Then the receipt: "2 added to Apple Card. 1 to check.", with **Show them** and **Undo**. If the answer is lost, "coffer
  didn't answer. It may have been added. **Try again**", which is safe (§7).

## 5. When Apple changes a line

A line with another date, wording, buyer or amount is another print, so **it is added as a purchase like any other.** The
files list final entries only, so a correction is rare, and coffer can't tell one from a second purchase. If the line
resembles a purchase that the file doesn't list, the two go on coffer's list of possible duplicates. A person, or an agent
with the `review` area, merges or dismisses them there as any others, whenever they like. Until then both count.

**What resembles.** The same direction, clearing dates at most 4 days apart, and **two of transaction date, description and
amount equal**, whoever bought. If the purchase's clearing date is outside the file's first and last, where the file had no
reason to list it, those two must be the transaction date and the amount. A line is listed with the 8 nearest at most, in
turn when many are alike.

**Merging two statement purchases shows the line that came last,** whichever is kept. Each import has a number, one more
than the last one's, given under the write lock, and a record keeps the number of the import that added it. So neither a
clock nor a clearing date says which came last, for a merge or an un-merge: 12.00 with a note, merged with its
correction of 14.40, is 14.40 with the note. The category and the review stay as in any merge. The old record stays too, so
the old file adds nothing when it comes again, and un-merging takes the two apart. Two purchases of a bank merge as before.

| There, then the new file | What a person sees | Spending, then once merged |
|---|---|---|
| 45.00 at a restaurant; the same day and wording at 54.00, with the tip | 1 added, 1 to check | 99.00, 54.00 |
| 1,250.00 `ACME ONLINE` cleared 30 Nov; the December file has `ACME STORE`, 1 Dec, made the same day | 1 added, 1 to check | 2,500.00, 1,250.00 |
| 20.00 at a café and 20.00 at a bakery, made the same day, in two files | 1 added, 1 to check: they are two, so it is dismissed | 40.00 |
| 12.00 with a note; then 14.40 and 13.20 at the same shop | 2 added, 2 to check. Once one is merged the other is settled: one file lists both | 39.60, 27.60 |
| Two of 12.00, one with a note; then 12.00 and 14.40 | 1 added, 1 to check. The note stays where it is until a person merges | 38.40, 26.40 |
| 3,000 lines of 1.00 without a buyer; a new export names one on each | 3,000 added, 3,000 to check | 6,000.00, 3,000.00 |
| 4.50 coffees made on 30 Nov and 1 Dec, each in its month's file | 1 added, nothing to check | 9.00 |
| 45.00 `CAFE` becomes 54.00 `CAFE BAR` | 1 added, nothing to check. "1 purchase isn't in this file" (§5.3) | 99.00, 54.00 |
| 12.00 merged with its correction of 14.40; the first file again | Nothing added | 14.40 |
| The same; then a file with 12.00 and 14.40 | Nothing added. "1 purchase in coffer is two in this file" (§5.1) | 14.40, and 26.40 once taken apart |
| The same; then a file with 12.00 only | Nothing added. "1 entry is there as it was before" (§5.2) | 14.40, and 26.40 if it is taken apart |

**Of several equal purchases, which one is merged can matter.** Three of 1.00 are corrected, in two files. A line is listed
only with the purchases its file doesn't list, so one line may have a single candidate and another line several. If a person
merges the second line with the first one's only candidate, the last old 1.00 leaves the list and still counts. They had
been told, but coffer doesn't tell them again: they delete it or merge it by hand if no file shows the two are apart.
The same happens when they merge with the wrong one of two that said the same once, then dismiss what is left. What coffer
owes is that each import asks about every such pair, 8 at most for a line, and that a question ends only when a person
answers it or one file lists both.

**Which purchases a file lists.** A merged purchase keeps the records of what it showed before. So a line stands first for
a purchase that shows it, and only without one for a purchase that did. **This is chosen once, and the import stores it: for
each line, the one record it stood for** (`statement_import_lines`). Of several equal purchases nothing else can tell later
which one a file was about. What an import lists (§3) stays the lowest-numbered records, whoever holds them: that says only
which import owns a line.

**From then on everything about that file goes by the stored records:** its receipt, the preview when it is shared again, the
refusal of a merge (§5.1) and the list of possible duplicates. A record moves with a merge or an un-merge, so what the
file says moves with it, and never to an equal purchase.

- Three of 12.00, then a file with two of them and 14.40, which may be the third. The first is corrected later and merged.
  That file still listed the first and the second, so the third can be merged with 14.40.
- Two of 12.00. The first became 14.40, so a file with 12.00 and 13.20 is about the second. Then the first becomes 15.00, and
  14.40 is taken out of it. The file is still about the second, which can't be merged with 13.20.

**Purchases entered by hand.** A new line is paired with one by the rule for any bank's (M9). The preview does it, counts the
line in `to_check`, and the import asks about exactly those pairs. Merging a line into one of them ends no question about
another, as under M9.

An earlier version let a line replace the purchase it seemed to correct, after a choice before the tap. Every serious fault
of four reviews came from that choice, so it is gone.

**Bills.** A line pays a planned bill by the rules for any payment
([bill matching](2026-12-23-coffer-bill-matching-design.md) §2), in the import that adds it. One that waits on the list of
possible duplicates pays nothing until it is dismissed or merged. A correction does to a link what a bank's does (§7 there),
once it is merged: rent of 12.00 paid by its exact amount is open again at 14.40, and a member's link stays. While the merged
purchase may still be another one too, coffer's link waits at the amount of before and counts for nothing. If somebody
said which bill the purchase merged away paid, the amount that has to hold it is the one shown after the merge.
5,000 lines beside 100 bills, into a card with 20,000 purchases, took 0.7 s, as without bills, and 4.4 s when every line
has the one name of all 100 bills (a debug build on a busy machine, most of it under the write lock).

### 5.1 When a file shows that a merge was wrong

Two purchases of 12.00, café and bakery, came in two files, and someone merged them. A third file lists both: they are two,
and coffer counts 12.00 instead of 24.00. Nothing is parted by itself, since a person put them together. The preview and the
receipt say "1 purchase in coffer is two in this file", and link to it, where the existing un-merge parts them. They say so
when one purchase holds the records that two of the file's lines stood for. The receipt looks when it is read, so it says so
until they are parted.

**Two statement purchases can't be merged while each holds a record that a line of one import stood for:** that file listed
both. For the provider `statement`, `reported_as_two` (`canonical/side_by_side.rs`) goes by that instead of the sighting
times. Banks keep their rules.

**A question on the list of possible duplicates ends only if, besides, each of the two shows that very record now.** An import
looks at the questions among what it lists, and a merge at those of the purchase that is left. If one of them shows
something else by now, no file listed what is asked about, and the question stays:

> 12.00 and 14.40 came in two files, then a file with 12.00 and 13.20. Coffer asks whether 13.20 is 14.40. A person merges
> 12.00 with 14.40, so that purchase shows 14.40. The third file listed 12.00 beside 13.20, never 14.40: still asked.

So a merge can be refused while its question stays, until a person dismisses it or a file lists what both show. If the
person knows that the two are one, the line of before is another purchase's: they take it apart, as §5.2 says, and then merge
the two. The refusal then says so: un-merge that earlier line first, then merge. It says so only when every file that lists
both does so by a line of before; when one lists both as they show now, it says they are distinct purchases.

### 5.2 When a file lists a purchase only as it was before

12.00 was merged with its correction of 14.40. Then a file lists 12.00 and not 14.40. Either it is an older file, or another
purchase, equal to the first as it was: the lines are the same, so **coffer can't know, and adds nothing. It says so.** The
preview and the receipt say "1 entry is there as it was before it was merged. If it is another purchase, take it apart", and
link to it, where the existing un-merge makes the line a purchase of its own. They say so of a purchase that holds the record
that one line stood for and shows another. The receipt looks when it is read, as in §5.1: a file whose line was corrected and
merged since says it too.

### 5.3 When a file doesn't list a purchase that was there

45.00 `CAFE` became 54.00 `CAFE BAR`. Nothing says that the two are one, so they aren't asked about, and both count. The
preview and the receipt say which purchases of earlier statements, on days this file covers, it doesn't list: how many, and
the first 5,000. **It only tells.** Nothing is merged, changed or flagged. The receipt works it out when it is read, for the
purchases that were there before its import.

**A file covers the days between its first and last,** of the days made and of the days cleared: a purchase counts when both
of its days are between them. **On a first or last day it counts only if the file adds a line made on the same day,** in the
same direction. So nothing is said of a file exported in the middle of its last day and shared after a later one, nor of one
exported by the day made, whose last lines cleared in the next month beside that month's own. A line that replaces a purchase
on such a day is new, so it is told. What isn't told: a correction that also moved the day made, on a first or last day. A
file that a person cut by hand is told like any other.

**Outside the file's days it counts only beside a line that the file adds and that it may have become:** made on the same
day in the same direction, cleared at most 4 days from it, and **with a word of 3 letters or more in both descriptions, or
the same description**, as a print takes it (§3): 12.00 and 14.00 at `H&M`, which has no such word.
Words are read as in the names of bills ([bill matching](2026-12-23-coffer-bill-matching-design.md) §4): whole, whatever
their case and accents, and never one with a digit in it. 45.00 `CAFE` cleared 30 Nov and became 54.00 `CAFE BAR`, cleared
29 Nov, the file's last day: it is told. 45.00 `CAFE` cleared 30 Nov and 6.00 `BAKERY`, made the same day, cleared 1 Dec and
is in December's file: nothing is said, or a person who shares a file every month would be told at each month's end.

- **What this misses:** a correction at a month's edge that changes the amount and every such word of the description. Both
  count, and nobody is told. The same goes for a name without such a word that changed at all, `H&M` to `H&M 24`, and for a
  correction that moved the day made.
- **What it tells for nothing:** two purchases of one day at one shop, or with any word in common, that cleared on both sides
  of a month's end. Coffer can't tell those from a correction.

### 5.4 When a person takes two apart again

A merge ends a question when one file lists both purchases as they are then. Files {12.00}, then {14.40, 16.00}: 12.00 is
asked about with both, and merged with 14.40 it can't be 16.00. Once a person takes the two apart, nobody has said that 12.00
isn't 16.00. **So before a merge or an un-merge each open question about its purchases is written down, and an un-merge asks again those that nobody answered,** in the same
transaction, by the one rule in the [design](2026-10-30-coffer-design.md) §8.4. It also asks about what each of the two
resembles, the line taken out and the purchase that stays, unless a file or a person tells them apart: what came while they
were one was never asked about with either.

- **A question written down isn't asked again, nor about another purchase, when a file refuses to have the two merged** (§5.1), unless both hold the very
  lines they held when it was open. 12.00 and 13.20 of one file were corrected and merged since, and coffer asks whether they
  are one. Merging them is refused until the 12.00 is taken out, and the question waits for that. A bakery's line merged into
  one by mistake and taken out again changes nothing: it is asked as before.
- **So one question may come back that a file has answered by its lines of before.** 13.20 became 14.00 in a later file and the two
  were merged, and whether the 12.00 is that purchase was never answered. Once a wrong merge of the 12.00 is taken apart, it is
  asked again, once. Merging is refused, the person says that they are two, and nothing asks again. The files alone
  can't settle it: they say as much of the question in the bullet above, which has to come back.
- **What this misses:** a file that ended a question is undone while the merge stands. It is asked again only at the un-merge.
  Merges from before coffer wrote questions down go by resemblance alone.
- **Resembles** is as above. Whether a file had a reason to list the other goes by the files that list one of the two. If none
  does any more, two of the three are enough, since nothing says that a file had no reason.
- **Not asked about by resemblance:** two that a person told apart, before the merge too, and two that one file lists, even as one of them was
  before a merge, since coffer refuses to merge these.
- **A question the merge carried goes back to the line it was about,** when that resembles the other purchase and nothing left in
  the one that stays, but for what a person told from it, ever did. A bakery's 30.00 was merged into a shop's 12.00 with its question about 33.00: the question leaves
  with the 30.00. If either may be meant, both are asked about. If neither, the question stays with the one that stays:
  a line that passes through a purchase answers nothing, nor does an answer about another line of it.
- **Between two purchases entered by hand it stays** with the one that stays, whatever it began with. Coffer asks about two such
  in no other way, so if it left, both could count and nothing would ask again.
- **Each of the two is brought to 8 questions at most,** the nearest first, so one un-merge raises 16 at most by resemblance. Those that were open come back however many there are.
  Doing it again adds none. One that already had more keeps them.
- An undo and an un-merge use one rule (`sync/statements/may_be_one.rs`). They differ in one thing: an undo asks nothing about two
  that no file lists any more, as both were lines of the undone one (§6).

## 6. Undo

For each purchase with a record that this import lists and no other does, the first row that fits:

| The purchase | What happens |
|---|---|
| A person merged it from two statement purchases: it holds two statement records | Stays whole, with all its records, over any number of undos: café 12.00 and bakery 12.00, merged, both imports undone, is still one of 12.00 |
| Entered by hand as 30.00, then merged with a line | The record goes, and it is the person's again at 30.00, without a buyer (`return_to_person`) |
| Someone worked on it (`is_someones`): a note, a category, a review, a transfer | **Kept, with its record** |
| None of these | Deleted, with its record |

- **A kept purchase keeps its statement record,** buyer included, so its note can't move to another purchase, and the same
  file later finds it "already there". The undone import's receipt lists it. **It can be deleted by hand,** with its records,
  when none of them is listed: one more case in `refusal` (`ledger/transactions/deleting.rs`). A transfer leg is unlinked
  first, as today.
- **The preview** says each number: "Undo removes 2 purchases. 1 stays because someone worked on it." It also says how many pairs will be asked
  about again, but for those with a purchase entered by hand that no line shows. It carries a `plan`, a
  digest of the revision and outcome of each purchase the import lists, those that another file keeps included, and of these
  pairs, which the undo sends back. If it differs by then: 409 `conflict`.
- An undo is worked out under the write lock, by code of its own. From unbinding it shares only `delete_untouched`, made to
  take the purchases rather than a `Plan`. What a deleted one was asked about with is asked about again (M9).
- **A line of another file may have stood for a record that goes.** That line then gets a record its own import lists and
  none of its lines stands for: there is always one, since it lists as many as it has lines. The schema refuses to delete
  the record before, so an undo that forgets this fails and loses nothing. The new record is chosen as an import chooses
  (§5): one that its purchase shows first. If no purchase shows it, the undo's preview says so: "Another file lists 1
  entry only as it was before it was merged", with the purchase, where un-merging makes it one of its own again.
- **A question ends with a line that moves, if its file now lists both** (§5.1): the line is about a purchase it wasn't about
  before. An undo and a deletion by hand look at the questions about each purchase that a line moved to.
- **Two purchases that are both the person's own again stay a question.** 12.00 and 14.00 were entered by hand, merged with
  a line each and asked about as one. Undoing both files answers nothing, so the question stays, and the person merges the
  two, saying that what they typed of one goes, or dismisses it. It doesn't keep the next file's lines from being asked
  about with the ones entered (M9).
- **The receipt of an undone import says what it kept,** and nothing more of its lines: it proves nothing any more.
- **An undone file proves nothing, so the undo asks again** about two purchases that it listed both, each as it is, when both
  stay, resemble each other (§5) and another file lists one of them: that file and the other purchase may be about one. Files A {12.00}, B {12.00, 14.40} and C {14.40}, imported as B, A, C: once B is undone,
  12.00 and 14.40 stay and are asked about, as when only A and C were ever imported. Not asked about: two that another file
  lists both, by the lines as they stand after the undo; two that a person told apart; two that are on the list already.
  - Two that no file left lists aren't asked about either. Both were lines of one file and stay only because somebody worked on
    them, and nothing left could be counting one of them twice. Twelve coffees of one day, each with a note, leave no question.
  - Whether a file had a reason to list the other (§5) goes by the files left that list one of the two.
  - Each purchase is listed with 8 earlier ones at most, the nearest first. The questions are audited like those of an import.
    Sharing the file again ends them, as any import does.
  - Many purchases alike can still leave many questions: of twelve coffees of one day, each with a note, another file lists
    nine, and each of the three others is asked about with 8 of these, 24 in all. The preview says how many before anything
    happens.
- **An answer that two purchases are apart doesn't keep one of them.** It goes with the purchase, and the same file later
  asks again.
- **One gap is accepted.** B {12.00, 14.40} is undone with a note on each purchase, so nothing is asked, and only then A
  {12.00} and C {14.40} are shared. Both lines are there already, so nothing is asked then either. Both were lines of one
  file: if the files say the truth, nothing counts twice.
- **Orders do as at an unbinding** (order links design §2). A person's, or their word that there is none, keep the purchase.
  An agent's go with a purchase that nobody else worked on, and its `transaction.delete` entry says which. A purchase given
  back keeps its orders. The `plan` covers them, as part of each purchase's revision.
- **A deletion by hand that moves a line of another file says so** in its audit entry: `lines_moved`, how many, and
  `lines_moved_in`, the imports.
- **A closed account's imports can be undone,** as its purchases can be deleted.
- A line asked about with 8 purchases that all go isn't asked about a ninth: an undo works out again only what two that the undone file listed both resemble.

## 7. What happens on "Add"

**One connection per account that takes statements,** provider `statement`, with one provider account, bound to it. It has
no credentials and isn't in `ProviderRegistry`, so the scheduler passes over it. Connection operations don't show it (404).

| Refused, with 409 | Message |
|---|---|
| Importing into an account that a live bank or phone connection feeds, or with an imported purchase that holds no statement record (a bank fed it before) | "A bank feeds this account, or did. A statement needs an account of its own." |
| A first statement for an account that isn't a credit card. One that took statements goes on taking them, whatever its kind is since | "a statement goes to a credit card account" |
| A file around whose days the account holds over 20,000 records or transactions, whatever brought them, or of whose lines other cards hold over 20,000 records: all are read, under the write lock in an import | "This account already holds too many entries around the days of this file. Export a file of fewer days." |
| Binding a bank to an account with a statement record | "Statements feed this account. Undo its imports and delete what they kept, or choose another account." |

All are checked under the write lock, in the import and in `bind_in`. Triggers hold the same whatever the code does, but
for the imported purchase of a bank that is gone, which only the import checks. `is_linked` (`store/accounts.rs`) gets one
condition, `provider <> 'statement'`, so purchases can still be entered by hand. No bank's answer changes.

**One import runs at a time.** Another waits up to 10 seconds, never past its request's one deadline (the request limits design, §3.2), then gets a 503 `busy`. The file is read before the write
lock, without the rule on days too late: what is there already is answered whatever the household's day is by then. Then, in one `Store::begin_for(actor)`:

1. Check the rights again.
2. **This operation id is known:** answer its receipt, also when that import was undone or the account closed since. With
   another file: 409.
3. A closed account or another currency is refused. **The same lines are active,** in any account, by a digest over the sorted prints of the final lines. In the chosen
   account: note the operation id, audit `statement.import_known` and answer that receipt. In another, or for a new one: 409, "This file is already in
   <name>. Undo that import first." The receipt of a known file or operation is read once the write lock is given up: later
   files may have added any number of purchases on its days.
   Only then, since the file is new, is it read by the household's day under the lock: a date after tomorrow is refused.
4. Compare the preview's `plan`, **one digest, made in one place, of the preview itself and what the result depends on**:
   the preview is part of it whole, so nothing it shows can be left out. Beside it go every line of the file by its print, each new
   line with all of it that is stored, merchant included, the record it becomes, the purchases it is listed with, one entered
   by hand included, the record that each line already there stands for with the purchase that holds it now, since a merge
   may move a line to an equal purchase and leave every count as it was, and for a new account the
   accounts that take statements in the file's currency: two files previewed before there was a card never make two of them.
   The preselected card is part only if the person was shown it and chose none. If the digest differs, 409 `conflict`, and
   the phone shows the new preview.
5. Create the account if asked (`Ledger::insert_account`), and the connection the first time.
6. Add the missing lines (below). Write the import, what it lists and what its lines stand for. Audit `statement.import` by the person. Whatever
   fails, nothing is left, as when `listed` isn't `new + already_there + not_final`: a bug, so a 500.

**Adding doesn't go through `apply_account_batch`,** whose work is to place records among other purchases. A new function in
`sync/apply/` calls the steps it is made of: `Apply::create` for a new line (the purchase, its record, rules and audit),
then once for them all `ask`, for the pairs to check. A line already there is written nowhere but in the import's list.
What `to_check` counts is in §9.

| Retry | Result |
|---|---|
| 600.00 into a new account, answer lost, someone undoes it, the phone tries again | The receipt, marked undone. No second account, 0.00 |
| The same file shared again after an undo, a new operation | A new import, 600.00 |
| The same file for a second card | 409. 600.00, never 1,200.00 |
| Two overlapping files previewed before there was a card, both added to a new one, one after the other or at once | The first makes the card. The other gets 409 `conflict`, and its new preview proposes that card |

## 8. The store

| New | Why |
|---|---|
| `statement_imports`: id, `number` (§5), provider account, member, digest of its lines (unique while not undone), first and last clearing date, the three counts, `imported_at`, `undone_at`, `undone_by` | `sync_runs` keeps its counts in a sentence, and the scheduler works it off |
| `statement_import_records`: import and source record, both the key, `ON DELETE CASCADE` on the record. An undo deletes its import's rows, but for kept purchases | Several imports list one purchase |
| `statement_import_lines`: import and source record, both the key: the record each line stood for. It holds its record, with no cascade | What a file says of two purchases (§5), which the lowest-numbered records don't |
| `statement_operations`: member, operation id, import, the first two the key | `idempotency_keys` expire after 24 hours |
| `transaction_sources.import_number`: the number of the import that added the record | Which of two lines came last. It stays when that import is undone |
| `transaction_sources.buyer`, `transactions.buyer` and its `buyer_key`, for comparing names | §10. Empty for every other provider until it reads one |

**At most 500,000 rows of `statement_import_records`,** about ten years of a file every day. Then an import is refused with
409, "Undo older imports first": undoing one whose lines a later file has too removes no purchase and frees its rows.

## 9. The API

It ships after the app's sign-in (branch `app-sessions`). `Action::ImportStatements` is a person's, in a browser or in
the app, which exists for this (`Actor::is_person`), and needs write access to every account, as a bind does. No agent's
token meets it, `everything` included. No MCP tool.

- **Rights are checked before the body is read.** Bodies here may be 3 MiB and 64 KiB, since JSON can triple a text; other
  routes keep their limit. Pace and places are the request limits design's (branch `request-limits`).
- **`require_same_origin` passes `/api/` today because it takes bearer tokens only.** If a session in a cookie is ever
  accepted there, its request must carry the public origin, as a page's form does. Built with the first route that does.

A preview can also name a new account (`"into"` as in the import): `null` means the preselected one. A name that can't be an account's is refused there, not only at the import.

Besides the two below, `GET /api/v1/statement-imports` lists what was stored of each import, a page at a time, the
latest first, and `GET .../{id}` gives a receipt, worked out when it is read; `GET .../{id}/undo-preview` and
`POST .../{id}/undo` do §6 (an import already undone answers its receipt). **`to_check` in a preview** is how many lines would be added beside a purchase
they may be, of an earlier statement or entered by hand. **In a receipt** it is how many of the purchases the import lists,
those already there too, are flagged when it is read: those its lines stand for (§5), so never an equal one it doesn't list. The phone makes `operation` at the tap, and keeps it with the file until it has a receipt or
a refusal.

**As built.**

- `http/places.rs` checks who may import on every route under `/api/v1/statement-imports`, once the credential is known
  and before the body is read. It goes by the route the router matched, never by the address as sent, so no other spelling
  gets past it, and a route added there later is refused to agents without anyone declaring it. The service checks again
  in each operation.
- The list, the receipt and the undo's preview depend only on what is stored, so they carry the household's state to the app.
- An import, an undo and the preview of either take a place before their body is read: one for a member, and two in all.
  Others wait 10 seconds, holding nothing else, then get a 503 `busy`, `not_started`. The limit is the member's, not the
  session's: two phones share it. Whoever waited is looked up again.
- A receipt read later is compared with at most 25,000 entries around the import's days: the 20,000 an import may meet and
  the 5,000 it may add. Past that `not_listed` is `null`. Every list of purchases has at most 5,000.
- A refused file is a 422 with `reason`, `column` (the layout's name) and `line`.

```json
POST /api/v1/statement-imports/preview    { "content": "Transaction Date,…", "into": null }
200 { "plan": "…", "from": "2026-11-01", "until": "2026-11-30", "currency": "USD", "listed": 42, "already_there": 38,
      "to_add": 2, "to_check": 1, "merged_but_two": [], "listed_as_before": [], "not_listed": { "count": 0, "purchases": [] }, "not_final": 2, "suggested": { "account": "<id>", "name": "Apple Card" }, "looks_like_another": false,
      "elsewhere": [] }
POST /api/v1/statement-imports    { "operation": "<uuid>", "plan": "…", "content": "…",
                                    "into": { "account": "<id>" } }        or  { "new_account": { "name": "Apple Card" } }
201 { "id": "<id>", "account": "<id>", "listed": 42, "new": 2, "already_there": 38, "not_final": 2,
      "to_check": 1, "merged_but_two": [], "listed_as_before": [], "not_listed": { "count": 0, "purchases": [] }, "kept": [], "undone_at": null, … }                    200 for a known one
422 { "code": "statement_refused", "reason": "sign_disagrees", "column": "Amount", "line": 17, … }
```

## 10. For the owner

**The real export came on 2026-12-29.** Only its layout is kept (§2.1).

**The buyer's name is kept as a field of its own, `buyer`,** on the record and the purchase, not in the memo. Somebody says
once which member it is, and past and later purchases show them, unless a person was set by hand:
[who bought it](2026-12-24-coffer-buyers-design.md). The stored assignee doesn't change, so a name alone never makes a
purchase one that someone worked on (§6). Every agent that can read the card's purchases sees the name.

## 11. Steps, each one pull request, 2 to 4 with a security review

| | What | Accepted when |
|---|---|---|
| 1 | The reader and the print (§2.2, §3), pure functions, with a made-up layout in the tests. **Can start now** | Each row of §2.2 is a test, and no error holds a value. Generated garbage neither panics nor takes more than linear time. Equal prints for lines that differ in merchant, type or category, others for each field of the print |
| | *From the owner's export:* Apple's layout, the two tables of §2.1 | A made-up file of the real form reads exactly. Nothing "to confirm" is left. **Done** |
| 2 | The tables, the `buyer` field, provider `statement`, preview and import (§5, §7) | Each row of §5, §7 and, without undos, §3 is a test. A failure at each write leaves nothing. 5,000 lines of one print, and 5,000 that resemble others, into an account with 20,000 purchases, stay in the test's time limit, equal or not, with the time under the write lock written in the PR. No bank test changes |
| 3 | Undo, its preview, deleting a kept purchase (§6) | Each row of §3 and §6 is a test. Generated orders of import, undo, merge, un-merge and deletion keep the three statements of §3. A stale plan is refused |
| 4 | The API (§9), once the app's sign-in has shipped | **How many previews run at once is bounded**, in all and for one member, with a test: each reads up to 20,000 entries. The API's text on merging says what §5 does. An agent token with `everything` gets a 403 from each operation, reads included, before its body is read. **Built** |
| 5 | The share extension (the app's repository) | On a real phone: share, one tap, receipt; again, all there; the network cut after sending, "Try again" shows the first receipt |

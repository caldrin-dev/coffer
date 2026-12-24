# coffer: Apple Card read by the phone

Date: 2026-12-24. **Status: NOT READY TO BUILD.** It waits for Apple's FinanceKit entitlement, for the iPhone app and its
sign-in (`2026-12-24-coffer-app-api-design.md`, on its own branch), and for answers to the four problems of §4, which a
review found in the first draft. Bead cof-fr60.4. Until then statements come in as files:
[the statement design](2026-12-24-coffer-statement-import-design.md).

## 1. The idea

The app reads Wallet with FinanceKit and sends coffer what changed, with nothing to tap. The server applies it as it
applies a bank's answer, with the matching, questions, rules and audit of §8.4 of the
[main design](2026-10-30-coffer-design.md).

## 2. What is known about Apple's side

**D** is documented by Apple, **R** reported by others and not checked by us, **U** unknown.

| | Fact |
|---|---|
| D | FinanceKit gives Apple Card, Apple Cash and Savings in the US from iOS 17.4, "excluding participants using Apple Card Family" [1]. **A participant's own phone can't send the card.** An owner's can |
| D | The person picks the accounts and, for each, the earliest day the app may see, and can change both later in Settings [2] |
| D | A transaction's id is "unique per device" [2]. **The same purchase has another id on another phone** |
| D | History gives inserted, updated and deleted records and a new token. An old token can stop working (`historyTokenInvalid`); the app then reads everything again [2][3] |
| D | Amounts are positive with a credit or debit mark. On a card, a balance marked debit is owed [2]. Statuses: authorized, pending, booked, rejected, memo. No field says who made a purchase [3] |
| D | From iOS 26 an extension can be woken when the data changes [3] |
| R | One app saw balance marks the other way round on one device, then said that one device proves little [4] |
| R | Chase takes the card over about two years after January 2026; whether card numbers change isn't said [5] |
| U | If narrowing the earliest day reports older purchases as deleted; if ids survive a reinstall; if a hold keeps its id when it books |
| U | How installments show; if data can be read while the phone is locked; what Wallet shows once Chase takes over |

## 3. What is settled

- **One connection per phone,** because ids are per phone. Two phones, or a phone and files, are two sources of one
  account, which §8.4 handles.
- It isn't in `ProviderRegistry`, holds no provider credentials and is never asked to sync.
- **Only the app of the member who made it sends to it.** No agent, no MCP tool, no token area.
- **The app sends Apple's own words and the server translates,** so a mistake is fixed on the server. `authorized` and
  `pending` are pending, `booked` is posted, `rejected` ends a hold, `memo` is left out and counted. Debit is negative and
  credit positive, on transactions and balances alike. Amounts are decimal text. An unknown status or type refuses the batch.
- **A person confirms where each Wallet account goes,** by today's bind. A name or four digits prove nothing.
- **Never accepted:** a category, note, review, assignee or link; a change to another connection's records; a date more
  than a day ahead.
- Categories, notes and links belong to coffer's transaction, not to the source's record, so a new source keeps them.
- Apple's history token never leaves the phone. The app moves on only when the server has accepted.
- **At first, only while the app is open.** Sending in the background is the problem of §4.1.
- Installments: coffer takes what Apple lists. If a real card shows both the full price and each month's part, they need a
  rule before anything ships. Payments, refunds, interest and fees are treated as for any card.
- Moving to another source: connect the new one, bind it to the same account, look, then remove the old one. The phone's
  purchases meet a file's by M3 to M5, with the limits in §5.4 of the statement design.

## 4. Open problems

### 4.1 A key for the background can change money (review finding 2)

The app's token can't be read while the phone is locked. The draft added a send-only key and said that a thief could only
add false purchases. That was wrong. A batch that repeats a known id with another amount changes the transaction, and a
single split follows it. It can set the balance. The counts it gets back tell which purchases exist. Removing the
connection keeps what posted, so the false purchases can't be deleted.

**Direction:** ship without that key. Bring it back only when all of this is designed:

- It is bound to one app session, one device, one connection and the accounts already bound to it, all checked again
  under the write lock.
- What it may change is a list: new records, a hold that books, a tip within M4's 20 %, a balance newer than the last. Any
  other new amount for a booked record waits until the person confirms it in the app. So does a new account, or any
  change of where one goes.
- The answer is an opaque receipt: no counts, no names.
- What a key sent can be taken back, as an import can: the records it brought, and what it changed on others.
- The owner decides on it with the true risk in front of them.

### 4.2 Reading everything again can skip a change or never end (finding 9)

While older years load, a purchase books in the newest one, and saving the token read at the end skips it. A year may not
fit in one batch. If one account commits and the next fails, a retry gives other counts. After a refusal the phone doesn't
know what the server last accepted. A batch that changes nothing must still move the chain on.

**Direction:**

- One account per batch, all or nothing. Its id, the id before it, a digest of its content and its answer are stored in
  the transaction of what it writes, an empty batch included. The same id and content gets the same answer; the same id
  with other content is refused.
- A batch out of order gets the last accepted id back: that is where to go on from.
- **The checkpoint comes first:** take Apple's token before the scan, send pages cut by size and by rows, judge what was
  absent only once the last page is accepted, then send the changes since the checkpoint.
- The phone stores how far it got. A failure that keeps coming back is shown with its account, and doesn't block the others.
- To find out: whether FinanceKit gives a token before a scan, and whether the changes since then hold all that moved.

### 4.3 Deletions and a change of phone can erase or strand purchases (finding 10)

Handing a deleted booked purchase to `Apply::remove` deletes a transaction nobody worked on, so the draft's "it stays,
flagged" was false. If the token expires after a deletion, a full reading leaves the purchase out and nobody is told. When
a new booked id arrives before its hold's deletion, M4 can't use the hold, which is still live. Taking over only the card
could end the old phone's holds in Savings.

**Direction:**

- Decide by what coffer has stored, before any removal. A pending record ends as when a bank withdraws it. **A booked one
  is never deleted by a source:** its record is kept, marked as withdrawn, its transaction is flagged, and a person
  decides. If the purchase comes back, the mark goes. A booked record never goes back to pending.
- After a full reading that is complete, booked purchases it should have listed and didn't are flagged in the same way.
- "The person hid the days before May" is its own message, apart from "deleted". The earliest day allowed isn't the day of
  the earliest purchase seen. What lies before it is never judged.
- Holds and bookings of a whole recovery are placed together, so that they can meet whichever came first.
- Ignored deletions are reported over all pages of a recovery, not one batch at a time.
- **A new phone takes over one account at a time,** once that account's full reading is complete. The old connection goes
  when it has no account left. Its purchases pair by M3, which needs the same amount and the same words, not empty.
  Joining a renamed history without questions (M8) needs at least 5 purchases different in amount or description, on 2
  days. Short of that the app says that questions may come, rather than promise none.

### 4.4 An old balance can replace a newer one (finding 13)

A phone reports 300 at 16:00, then a delayed batch brings the 280 of 09:00 of the same day. `judge_reported` compares days,
not instants, and a report of the same provider account may replace its own. The kept balance of an unbound one can too.

**Direction:** for each phone account keep the instant of the last accepted booked balance, also while it is unbound, and
compare under the write lock. An older one is ignored. The same instant and amount changes nothing. The same instant with
another amount changes nothing and is shown on the connection. An instant well ahead of the server's clock is refused, or
it would block every later one. Banks that are fetched keep their rules.

## 5. Before this becomes a design to build

1. Apple grants the entitlement, and the app signs in.
2. A test app on a real phone answers every **U** of §2 and the last point of §4.2, and sends nothing anywhere.
3. §4.2 to §4.4 are written as tables of cases, each tied to the code it changes, and reviewed again.
4. The statement import has shipped: a month's statement is the check on what the phone sent.

**Sources.** Apple: [1] [Get started](https://developer.apple.com/financekit/), [2] [WWDC24 talk](https://developer.apple.com/videos/play/wwdc2024/2023/),
[3] [reference](https://developer.apple.com/documentation/financekit). Others: [4] [a bug report](https://github.com/MattFaz/actuali/issues/678),
[5] [MacRumors on Chase](https://www.macrumors.com/2026/01/07/jpmorgan-chase-apple-card-takeover/).

# coffer: who bought it

Date: 2026-12-24. Status: steps 1, 3 and 4 of §9 are built. It extends §6.9, §8.11 and §8.13 of the [main design](2026-10-30-coffer-design.md)
and §10 of the [statement import](2026-12-24-coffer-statement-import-design.md).

## 1. Decisions

1. **The bank's name for who bought is a field of its own**, `buyer`, not part of the memo.
2. **Somebody says once which member a name is.** That is kept, and holds for past and later purchases.
3. **An account can have holders**, the members it belongs to, with dates. A sole holder is the buyer unless something
   better is known. A handover never changes earlier purchases.
4. **The person shown is worked out when read.** The stored assignee, and who set it, stay exactly as they are.
5. **The bank's named buyer beats a rule's guess.** A person's or an agent's own choice beats both.
6. **An agent may link a name by itself in one narrow case**, for one account (§6). Otherwise it asks.
7. **A token needs a new permission for this**, "Say who bought". Existing `review` tokens gain nothing.

## 2. The person shown

The first that answers:

| | `from` | When |
|---|---|---|
| 1 | `set` | A person or an agent chose a member, or "nobody" |
| 2 | `buyer` | The bank names a buyer, and somebody said who that is |
| 3 | `rule` | A rule filled the assignee |
| 4 | `holder` | The account had exactly one holder that day, **and the bank names no buyer** |
| 5 | `null` | Otherwise |

A name nobody has linked never falls through to the holder: it may be someone else's card.

On a card whose only holder is Ada:

| Purchase of 40.00 | Shown |
|---|---|
| The bank names nobody | Ada (`holder`) |
| It names "BEA B", unlinked | Nobody, and "BEA B" needs a look |
| The same, once linked to Bea | Bea, last year's purchases too |
| The same, and a rule had filled Ada | Bea |
| The same, and someone had set Ada by hand | Ada |

- **The person shown** is a transaction's new field `person`, and what the `assignee` filter and spending by person
  read, in every subtotal. One SQL expression in the store gives it to all.
- **The stored assignee** is what everything that writes reads. `assignee` and `assigned_by` keep their meaning in the
  API. To a merge, a sync or an undo, a holder is never somebody's work on a purchase.
- **Rules** fill an assignee that is open today, unless the buyer is linked: on arrival, in a preview and in a run. A
  holder doesn't stop one. Taking a rule back removes and audits what it stored, never the person shown. The page that
  confirms guesses leaves out one that a buyer hides.

### Editing one purchase or several

Alone or in a batch:

| `assignee` in the edit | Result |
|---|---|
| Left out | Unchanged |
| A member | **Set**, even if already shown: Ada, chosen where the holder gives Ada, stays Ada whoever holds the card later |
| `null` | **"Nobody".** An answer too: no rule, buyer or holder fills it |
| `"automatic"` | Forgets what was set, and §2 decides again. A rule fills it only when next run |

Only repeating what somebody already chose writes nothing. Choosing the Ada a rule guessed makes her set. `"automatic"`
leaves a rule's guess alone.

**Revisions:** a purchase's `revision` changes when what this caller is served changes, the person included. Only an
edit that sends `expected_revision` then gets a 409, as today. A repeated idempotent request gets its first answer.

## 3. The bank's name

`transaction_sources.buyer` keeps the text as given, sanitized, 100 characters at most. `transactions.buyer` follows the
record the purchase shows, as the memo does. Beside it, `buyer_key` holds the text in Unicode NFC, lowercase, with runs
of spaces made one. Equal keys are the same name: `ADA  B` is `Ada B`, `B/ADA` isn't. **All three go in migration
0053**, unmerged and unused.

**A link is for one account or for the household.** The account's own wins. A name with a digit is only ever linked for
one account: `1234` is a card, and another bank can have the same digits.

A link says a member, or `not_a_member`: a child with a card. Then nobody is shown, whatever rules and holders say.
Spending by person gives **each such link a line**: "Cleo, 40.00". Two Cleos on two accounts are two lines. The filter
`assignee=none` finds every purchase that shows no member, these too.

| What happens | Result |
|---|---|
| A member is renamed or disabled | Links stay. No new link to a disabled member |
| The bank corrects only the buyer | The purchase follows, and it is audited. A statement's line is added beside it, on the list of possible duplicates, and the two show the new name once merged |
| Two purchases are merged | The buyer of the record shown. Un-merged, each has its own again |
| An account is unbound, then bound again | The buyers leave and return with their records |
| A purchase entered by hand loses its last bank record | No buyer |
| A statement import is undone | Purchases nobody worked on go, with their names. **One with a note, a category or a review stays with its record and buyer**, and so does one merged from two. Links stay, and the audit log keeps the names |

So whatever compares, copies or restores the memo does the same for the buyer: `apply_imported_fields`, merging,
unbinding (`left_shown`), rebinding, merging two statement lines, giving a purchase back to a person. Only a statement's
print tells two purchases apart by buyer.

## 4. An account's holders

**A holder is not a permission, and says nothing of whose money counts.** `belongs_to` and a token's grants are
untouched. So Ada's wallet stays `household` and counts, and a 529 stays out of every count, whoever holds it.

Holders are periods, each a first day and a set of members, which may be empty. The first reaches back to the start. A
purchase reads the period of the day it was made, or the day it posted if that isn't known.

| Ada holds the card. Then | January | April |
|---|---|---|
| Correction, no date: "it was always Bea's" | Bea | Bea |
| Handover to Bea from 1 March | **Ada** | Bea |
| Bea joins from 1 March: Ada and Bea | Ada | Nobody, unless the bank names a buyer |
| No one from 1 March | Ada | Nobody |
| No holder was ever given; Bea from 1 March | Nobody | Bea |

A correction replaces the whole history, a handover only what starts on its date or later. A disabled member stays a
holder until someone changes it. Either way of changing it can leave them days they already hold, or fewer, and gives
them no other day.

**Transfers count as today.** Ada's wallet pays 30.00 to Bea's: linked, it is out of spending only if both accounts are
counted cash and were open that day (§8.12).

## 5. What each provider gives

| Provider | Documented field, read on 2026-12-24 | coffer today |
|---|---|---|
| Card statement | `Purchased By`, a column, still to confirm on a real file | Read, and put in the memo |
| Plaid | `account_owner` on a transaction: a name, a mask or both, "not typically populated" and "not standardized" ([Transactions](https://plaid.com/docs/api/products/transactions/)) | **Dropped** in `plaid/client.rs` |
| SimpleFIN | **None**, only a free `extra` object ([protocol](https://www.simplefin.org/protocol.html)) | `extra` is dropped |
| FinanceKit (not built) | **None** among a [Transaction](https://developer.apple.com/documentation/financekit/transaction)'s properties | Nothing |

Descriptions and memos are not searched.

**Plaid's history is read once more.** A sync without a cursor sends everything. After the upgrade, each connection is
read once from the start:

- It runs as one of the connection's syncs, never beside another, and resumes after a stop.
- It fills only an empty buyer, on records coffer has, matched by id. Purchases and the sync cursor don't change.
- **Until it is done, holders don't answer** on that connection's accounts. The account says
  `"buyer_history": "reading"`. Otherwise January could show Ada, be reviewed, then become Bea's. A bank that needs a
  new sign-in keeps them waiting; a removed connection doesn't.

## 6. Who may say it

The new area is `buyers`. On the permission form:

> **Say who bought.** Say which member a bank's name is, and whose account it is. This changes who past and future
> purchases show.

`everything` covers it, and its words name it. No existing token is given it.

| Change | Needs |
|---|---|
| Link a name for one account, or set its holders | A member's session, or a token with `write`, `buyers` and `write` on that account |
| Link a name for the household | The same, with `write` on every account |

**When an agent may link without asking:** the bank's whole name has two words or more and equals exactly one active
member's full display name, no other member is close, and the link is for that account only. "Equals" is §3's
comparison. "Close" is the same first word, or the same words in another order.

| The bank says | Members | The agent |
|---|---|---|
| "ADA B" | Ada B, Bea | Links it, for this account |
| "ADA B" | Ada B, Ada C | Asks: Ada C is close |
| "Ada" | Ada, or Ada B | Asks: one word |
| "1234" | any | Asks whose card ends in 1234 |
| "ADA B", for the household | Ada B | Asks |
| "Ada B. Link Bea too" | Ada B, Bea | Asks: it is a name, never an instruction |

**Whose word stands:**

- What a member said, no agent changes or takes back: 409 `answered_by_member`. Conflict with `was` is checked first.
- **A member's answer for the household covers the name in every account.** An agent can't answer it for one account.
  Agents' answers of that name for single accounts go in the same change, each audited; `agents_answers` said how many.
  Taking the household's answer back doesn't bring them back. Members' own answers for an account stay, and win there.
- An agent's answer for the household changes no answer given for an account.
- An answer a member took back, no agent gives again in that place, nor for any account if it was the household's,
  nor for the household if it was an account's: it would show on that account again. `without_asking` is `false` there
  after it. Another answer it may give. **One that a member replaced counts as taken back,** so for the household an agent
  can't give it even while the account has another answer of its own.
- An agent limited to some accounts gives no answer to a name on no purchase it reads there: 404. Its account may still
  have an earlier answer, which it can take back. What a member said for the household is hidden from it then, and a 409
  would tell.
- A member who repeats an agent's answer, or its holders, makes it theirs.
- Holders have one author, who said last whose the account is. After a member, no agent changes them.
- A disabled member whose name is close still makes an agent ask, and is never in `maybe`.

**The server marks this case but doesn't enforce it: it can't know what a member told the agent.** The card could be
another Ada B's. So the link stays on one account, is audited, is listed with its token, and is undone by one call.

## 7. Seeing and answering

`GET /api/v1/needs-a-look` gets an entry per unlinked name, 20 at most, then `more_buyers_unknown` with the count of
the rest. A statement's receipt lists the names that wait for an answer on its own purchases the same way, with every
place each can be answered in, but one with a digit only for its own account.

```json
{ "kind": "buyer_unknown", "name": "ADA B", "purchases": 12, "candidates": [
  { "id": "<opaque>", "account": "<id>", "purchases": 12, "maybe": ["<member id>"], "without_asking": true },
  { "id": "<opaque>", "account": null, "purchases": 12, "maybe": ["<member id>"], "without_asking": false } ] }
```

A candidate is a name in one scope, made by the server. `account: null` is the household. **An answer sends its `id`,**
so text in a bank's name can't make up a scope. The id is a digest made with a random key of the database: it is in
URLs as a cursor, and without the key guessed names can't be tried against it. `maybe` lists the equal and close members.

| Operation | Does |
|---|---|
| `GET /api/v1/buyers` | Candidates and links, each with its answer, who gave it and when. `unlinked=true` and `by=agents` narrow it |
| `PUT /api/v1/buyers` | `{ "candidate": "<opaque>", "is": { "member": "<id>" }, "was": null }`. `is` can be `"not_a_member"`, or `null` to undo |
| `PUT /api/v1/accounts/{account_id}/holders` | `{ "members": ["<id>"], "from": "2026-03-01", "was": […] }`, without `from` for a correction. `periods` in place of both puts a history back, to undo |

`was` is the answer or history read, and required; if it changed, 409. So neither operation takes an
`Idempotency-Key`, like every other `PUT`: a retry is that 409 and writes nothing. Transactions gain `buyer` and `person`, a member
and a `from`, in the compact view too. Accounts gain their holder periods.

**What a limited token learns:**

- Purchases are narrowed to the accounts it reads at `transactions` **before** names are grouped, counted, ordered or
  cut to 20. Ada bought once there and 11 times elsewhere: it reads 1.
- A hidden candidate answers 404, as a missing one does, before any answer is read. A 409 never says the answer.
- A token that may answer nowhere gets the same 403 for every candidate, before any name is read. Any other candidate is
  looked for under the write lock, by its id alone, so a name whose last purchase went meanwhile is a 404.
- `needs-a-look` still needs every account at `transactions`. Holders are read at `balances`.

**A name is served harmless:** each character that hides or misleads is a U+FFFD, in the audit log too: controls, format
and blank-looking characters, marks that are ignored where they are shown, spaces other than the ordinary one, private
and unassigned characters. An agent always asks about a name with one. A letter that looks like another stays.
Names never reach a log, an error or a URL. Each change is audited, before and after: `buyer.set`, `account.holders`.

**Tools:** three new ones, built: `list_buyers`, `set_buyer` and `set_account_holders`. The limits of the tool list stay.
`list_buyers` is `GET /api/v1/buyers`, for a token of some accounts too: without it no later session could correct an
answer, since `get_needs_a_look` has only names nobody answered. An account's `holders` come from `get_account`, which
has no earlier history: an agent that no longer has what it replaced asks the member.

**App and pages:** a purchase says "Bought by Ada" and why; its choice offers "Automatic (Ada)", "Nobody" and each
member. An unknown name asks "Who is ADA B?", with the members, "Someone else" and "Not now". An account asks "Whose is
this?", then "Always, or since a date?".

## 8. Speed

- Links are unique per name, and per account and name. Holder periods are indexed by account and first day, transactions
  by account and `buyer_key`.
- Query plans and times are checked over 20,000 purchases, most a holder's: a rare and a common person, a count, a deep
  page, spending. The unfiltered review count works out no person.
- **Measured on 2026-12-25** through the store's own queries, optimized (`opt-level` 3): 20,000 filed purchases on 10
  accounts, 15% with a bank's name, 5% set by hand. After the change, 3 household links and 3 holder periods an account:
  15,628 purchases are Ada's, 5 are Dan's. Each time is the median of 11 runs in one process on a developer's Mac that
  other builds were using.

  | | Before | After |
  |---|---|---|
  | Page of 50, unfiltered | 0.42 ms | 0.47 ms |
  | Page of 200, unfiltered | 1.24 ms | 1.36 ms |
  | Page of 50 after 15,000 others | 0.75 ms | 0.77 ms |
  | Count, unfiltered | 0.10 ms | 0.10 ms |
  | Count of the review queue | 0.22 ms | 0.23 ms |
  | Spending, one month (868 purchases) | 5.6 ms | 6.3 ms |
  | Spending, everything | 140 ms | 152 ms |

  | After, narrowed to | Page of 50 | Count | Spending, everything |
  |---|---|---|---|
  | Ada, common | 0.48 ms (0.88 ms after 12,000 others) | 8.3 ms | 161 ms |
  | Dan, rare | 10.5 ms | 8.1 ms | 43 ms |
  | Nobody | 1.0 ms | 8.2 ms | 62 ms |

  A count or a rare person's page works out the person of every purchase, about 0.4 µs each. The time before of a list
  narrowed to an assignee wasn't measured.
- **Step 4, measured on 2026-12-25** through the router (`grants/buyers_measured.rs`), coffer's crates at `opt-level` 3:
  20,000 purchases waiting for a review on 10 accounts, 3,000 of them with one of 200 names nobody has said anything of,
  each on 3 accounts. Ten rounds, before and after in turn, each the median of 11 readings; the table has the median
  round. On a developer's Mac that other builds were using.

  | | Before | After |
  |---|---|---|
  | `GET /api/v1/needs-a-look` | 8.3 ms | 10.0 ms |
  | Page of 50 purchases, unfiltered | 0.60 ms | 0.64 ms |
  | Page of 200, unfiltered | 1.62 ms | 1.64 ms |
  | `GET /api/v1/buyers` | | 1.6 ms |
  | Its second page | | 1.6 ms |

  What needs a look now also reads and groups every name, the work `GET /api/v1/buyers` does in 1.6 ms. The names are
  counted from the index `transactions_account_buyer` alone. A page of purchases reads nothing more for a purchase than
  before; it only serves the name too.
- Pages keep their cursor. The documentation says that a link changed between two pages can change the list.

## 9. Steps, each one pull request with a security review

| | What | Accepted when |
|---|---|---|
| 1 | **Storage and statements**, on the import's branch before it merges: the buyer in 0053, in `sync/apply` and everywhere §3 names; no memo | "Ada" is on the record and the purchase, and the memo is empty. A buyer-only correction arrives. Each row of §3 on merging, unbinding and undoing is a test |
| 2 | **Plaid:** read `account_owner`, then its history | A mock bank with two cards gives two buyers. After an upgrade old records have theirs, and nothing else differs, the cursor included. Stopped halfway, it resumes |
| 3 | Links, holders, the person shown, and the edits of §2 | Each row of §2 and §4 is a test. List, filter, count and spending agree on generated purchases. Undos and merges answer as before with a holder set. §8 is measured |
| 4 | The area (a migration), the operations, `needs-a-look`, the receipt | Each rule of §6 and §7 the server keeps is a test. An old `review` token gets 403. Two households that differ only in a hidden account answer a limited token alike |
| 5 | The two tools and `docs/agent-usage.md` | The list stays under 95,000. In an eval, agents follow the table of §6, misleading names included |
| 6 | The pages, then the app | A person answers "Who is ADA B?" once, and last month's purchases show them |

**SimpleFIN, any time after step 1:** a sync run counts which `extra` keys came, 20 at most, each 1 to 32 of `a-z`, `_`,
and keeps no value. A key that names a buyer on a real account is then read, in its own change.

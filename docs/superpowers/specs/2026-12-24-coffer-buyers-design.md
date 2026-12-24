# coffer: who bought it

Date: 2026-12-24. Status: proposed. It extends §6.9, §8.11 and §8.13 of the [main design](2026-10-30-coffer-design.md)
and §10 of the [statement import](2026-12-24-coffer-statement-import-design.md).

## 1. Decisions

1. **One idea of a person: the assignee.** The buyer is one way to know it, not a second person beside it.
2. **The bank's name is a field of its own**, `buyer`, on the bank's record, not in the memo.
3. **Somebody says once who a name is.** That is kept, and holds for past and later purchases, from any provider.
4. **An account can have holders**, the members it belongs to. A sole holder is the buyer unless something better is known.
5. **The assignee is worked out when read**, so correcting a name corrects the past at once.
6. **coffer never links a name by itself.** It lists the unknown ones for a person or an agent to answer.

## 2. Who a purchase is assigned to

The first that answers:

| | `assignee_from` | Why here |
|---|---|---|
| 1 | `set`: a person or an agent set or cleared it | "Nobody" is an answer too, and stands |
| 2 | `buyer`: the bank names a buyer, and somebody said who that is | A fact about this purchase |
| 3 | `rule`: a rule filled it | A guess from the description |
| 4 | `holder`: the account has exactly one holder, **and the bank names no buyer** | True unless the card was lent |
| 5 | `null` | |

A name nobody has linked never falls through to the holder: it may be someone else's card.

One SQL expression in the store says this, and everything reads it: a transaction, the `assignee` filter, the review
queue, its count, and **spending by person**. Without names or holders, nothing changes.

Examples, on a card whose only holder is Ada:

| Purchase of 40.00 | Assignee |
|---|---|
| The bank names nobody | Ada (`holder`) |
| It names "BEA B", unlinked | Nobody, and "BEA B" needs a look |
| The same, once linked to Bea | Bea, last year's purchases too |
| The same, and a rule had assigned Ada | Bea |
| The same, and someone had set Ada by hand | Ada |

Three rules change:

- Clearing an assignee that is shown but nobody set is now a real change: it writes "nobody".
- A rule doesn't fill the assignee of a purchase whose buyer is known.
- Linking a name changes the `revision` of its purchases, so an edit begun before gets a 409: read again.

A worked-out assignee isn't `user_state`: it never keeps a purchase from an undo, nor blocks a merge.

## 3. The name

`transaction_sources.buyer` keeps the text as the bank gave it, sanitized, 100 characters at most. `transactions.buyer`
follows the record the purchase shows, as the memo does. **Both go in migration 0053 now, while it is free.**

Two texts are the same name when equal after Unicode NFC, lowercasing, and making runs of spaces one: `ADA  B` is
`Ada B`, `B/ADA` isn't. Several names can be one member.

**A link is for the household or for one account.** The account's own wins.

- A name without a digit is linked for the household, unless one account is given: two people called "John" at two banks.
- **A name with a digit is always linked for one account.** `1234` or `ADA 1234` is a card, and another bank can have the
  same digits. So last digits map to a member too. A replaced card has new digits, and is asked about once.

A link says a member, or `not_a_member`: a child with a card. Such a purchase has no assignee, whatever rules and holders
say. Spending by person gives it a line under the bank's name: "Cleo, 40.00". If Cleo joins, one change moves it all.

| What happens | Result |
|---|---|
| A member is renamed | The link stays: it is to the member, not their name |
| A member is disabled | Links stay, and purchases show them. No new link to them |
| Two purchases are merged | The buyer of the record shown. Un-merged, each has its own again |
| An import is undone | Its purchases and names go. The link stays, and holds if the file comes back |
| A purchase of 100.00 is split 60.00 and 40.00 | Both parts are the buyer's |

## 4. An account's holders

Holders are members, none to all of them. **A holder is not a permission, and says nothing of whose money counts:**

| | Says | Changes |
|---|---|---|
| Holders | Whose account it is | Only the assignee, by row 4 of §2 |
| `belongs_to` | Whether the money is the household's | Net worth, forecast, reports. Untouched here |
| Grants | What a token may see | Access. Untouched here |

So Ada's wallet stays `household` and counts, and a 529 stays out of every count, whoever holds it. Its beneficiary stays
a label.

| Case | Result |
|---|---|
| A joint account, Ada and Bea | Nobody, unless the bank names a buyer |
| Ada's wallet pays 30.00 to Bea's, both in coffer | A transfer. Linked, it is no one's spending (§8.12), and each side keeps its holder |
| The same, Bea's wallet not in coffer | Filed under a `transfer` category: 0.00 spent. Until then it is uncategorized |
| Bea leaves and is disabled | She stays a holder until someone removes her. Then the joint account is Ada's, **past purchases without a buyer included** |

Holders have no dates (§9, question 2). An account's name ("Ada's wallet") is a hint to ask about, never an answer.

## 5. What each provider gives

Read on 2026-12-24.

| Provider | Documented field | coffer today |
|---|---|---|
| Card statement | `Purchased By`, a column, still to confirm on a real file | Read, and put in the memo |
| Plaid | `account_owner` on a transaction: "some combination of the sub-account owner's name and/or the sub-account mask", for one account with several cards. "Not typically populated" and "not standardized" ([Transactions](https://plaid.com/docs/api/products/transactions/)) | **Dropped:** `RawTransaction` in `plaid/client.rs` has no such field |
| SimpleFIN | **None.** A transaction has only a free `extra` object, whose contents each server chooses ([protocol](https://www.simplefin.org/protocol.html)) | `extra` is dropped. `payee` and `memo` are read |
| FinanceKit (not built) | **None** among a [Transaction](https://developer.apple.com/documentation/financekit/transaction)'s properties | Nothing. Only the statement names Apple Card's buyer |

A provider with no such field still has holders. No description or memo is searched for a name.

**Purchases synced before the field was kept:**

- **Statements:** none, since 0053 isn't released.
- **Plaid:** a sync sends only changes, but the whole history when the cursor is left out. So after the upgrade each
  connection is read once from the start. That writes only the buyer of records coffer has, matched by id, and leaves the
  cursor alone. What Plaid no longer has stays without one.
- **SimpleFIN:** if a field is ever found, only the days a sync asks for again get it.

Without a buyer, a purchase goes by rules, then the only holder.

## 6. Who may say it, and who sees it

| Change | Needs |
|---|---|
| Link a name for the household | Any member's session; or a token with `write`, the `review` area and `write` on every account |
| Link a name for one account, or set its holders | The same, with `write` on that account |

`review` already lets a token assign every purchase by hand. The area's words must say this too. Other account changes
still need `everything`.

- **A name is seen only with a purchase that has it:** `transactions` on its account. A name the actor can't see answers
  404, as one that doesn't exist. Holders are read with the account, at `balances`.
- **An answer is never overwritten blindly.** A change carries the answer it replaces, or gets a 409.
- **Undo** is the same call with nobody. Each change is audited: `buyer.set` and `account.holders`, before and after.
- Names are outside text: never in a log, an error or a URL, and data to agents, never instructions.

## 7. How a name gets its answer

`GET /api/v1/needs-a-look` gets an entry per unlinked name, 20 at most, then a count:

```json
{ "kind": "buyer_unknown", "name": "Ada", "account": null, "purchases": 12, "maybe": ["<member id>"] }
```

`account` is set when the name can only be linked for one account. `maybe` lists members whose display name is the same,
or where one begins with the other's whole words. A statement's receipt gives its names the same way.

| The bank says | Members | The agent |
|---|---|---|
| "Ada B" | Ada B, Bea | May link it: one member has exactly this name, and no other is close |
| "Ada" | Ada B | Asks: "Is Ada, on 12 purchases, Ada B?" |
| "1234" | any | Asks whose card ends in 1234 |
| "Cleo" | no one close | Asks |

`needs_a_look` needs every account. A narrower token sees the `buyer` of each purchase.

## 8. API, tools, app, pages

| Operation | Does |
|---|---|
| `GET /api/v1/buyers` | Names seen, their purchases and answers, `unlinked=true` to narrow it |
| `PUT /api/v1/buyers` | `{ "name": "Ada", "account": null, "is": { "member": "<id>" }, "was": null }`; `is` can be `"not_a_member"` or `null` |
| `PUT /api/v1/accounts/{account_id}/holders` | `{ "members": ["<id>"], "was": [] }` |

Transactions gain `buyer` and `assignee_from`, accounts gain `holders`, and a spending line by person can carry a `buyer`
instead of a member.

**Tools:** `get_needs_a_look`, `list_transactions` and `list_accounts` carry what is read. Writing gets two new ones,
`set_buyer` and `set_account_holders`: `review_transactions` edits the purchases it lists, and these change all of them.
They need about 1,500 characters (estimated), taken out of existing descriptions, so the limit of 95,000 stays.

**The app:** on a purchase, "Bought by Ada". For an unknown name, "Who is ADA B?", with the members,
"Someone else" and "Not now". On an account, "Whose account is this?".

**The pages:** no new one. A transaction's page shows the bank's name, where the assignee comes from, and the same
question. An account's page gets its holders.

## 9. Questions for the owner

1. **A rule says school fees are Bea's. The bank says Ada paid them. Should the purchase show Ada or Bea?**
   *Recommended: Ada,* who bought it. You can still set Bea by hand.
2. **Ada's card account becomes Bea's in March, and the bank never says who bought. Should January's purchases still show
   Ada?** *Recommended: no, they show Bea,* and you set the few that matter by hand. Keeping Ada needs a date on each holder,
   which can be added later.

## 10. Steps, each one pull request with a security review

| | What | Accepted when |
|---|---|---|
| 1 | **Statements**, on the import's branch before it merges: `buyer` in 0053 and through `sync/apply`; no memo | "Ada" is on the record and the purchase, the memo is empty, and every import test holds |
| 2 | Links, holders, and the one expression of §2 in every reader | Each row of §2, §3 and §4 is a test. The list, filter, count and spending agree on generated purchases. List and report are timed over 20,000 purchases |
| 3 | The three operations, `needs_a_look`, the receipt | Each row of §6 and §7 is a test. A token for one account can't tell a hidden name from a missing one. No name is in a log |
| 4 | **Plaid:** read `account_owner`; the one read of history | A mock bank with two cards gives two buyers. After an upgrade old records have theirs, and nothing else differs, the cursor included. Stopped halfway, it resumes |
| 5 | **SimpleFIN:** a sync run counts which `extra` keys came, by key only, 20 at most, each 1 to 32 of `a-z`, `_` | No value is kept. A key that names a buyer on a real account is then read into `buyer`, in its own change. Until then, holders |
| 6 | The two tools, and `docs/agent-usage.md` | The list stays under 95,000. In an eval, an agent links "Ada B" and asks about "Ada" |
| 7 | The pages, then the app | A person answers "Who is ADA B?" once, and last month's purchases show them |

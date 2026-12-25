# coffer — which bills are on autopay, and what pays them

Status: proposed 2026-12-25 (cof-1bz.38). It extends the
[bill matching design](2026-12-23-coffer-bill-matching-design.md), called "the matching design" here, and changes none of
its rules. `**[call]**` marks a decision the designer took, open to override.

## 1. For the owner to decide

1. **May your agent's word put a bill on autopay at once?** Example: you tell your agent "the phone is on autopay", and it says so in
   coffer. The phone then leaves the list of bills to pay yourself. *Pick: yes,* listed for 30 days as said by your agent, like its other
   answers. If the money doesn't come, the bill is said to be unpaid all the same. The other way, each one waits for a tap of yours.
2. **A card that isn't in coffer: may it be written as a short text,** such as "Green card, 4417"? *Pick: yes.* Otherwise those
   bills say nothing about their card, and you asked which card pays each. coffer refuses a text with more than four digits, so no
   card number ends up in it.
3. **Bills nobody has said anything of.** *Pick:* a line of their own under the list, "5 bills: nobody said whether they are on
   autopay", not mixed with those you pay yourself. Mixed, the list would name bills that pay themselves.
4. **You said that Blue card pays the rent, and the card is replaced.** Your word stands above an agent's, so your agent can't move the rent
   to the new card. *Pick: keep that,* with one button on the old card's page that moves all of its bills. The other way, an agent
   may change your word once the card is closed.

## 2. What is there today

- **Nothing says that a bill is on autopay.** No table, type or document has the word outside made-up test data.
- **An item can hint at an account.** `account_hint` (`crates/server/src/ledger/plan_items.rs`, `PlannedItemView`) is "the account it is
  expected on". It does two other jobs: it decides **who sees the item** (`plan_item_visible`, `crates/domain/src/policy.rs`),
  and it keeps income out of the totals when its account isn't counted (`uncounted_inflow`, `crates/domain/src/forecast/lines.rs`). It has no month
  and doesn't say who set it.
- **Amounts and schedules go by month,** append-only: `PlanVersions::in_force` (`crates/domain/src/plan/version.rs`) and
  `plan/schedules.rs`. A write counts from this month or the next.
- **Things are said once of a whole item** in `PUT /api/v1/plan-items/{item}/bills`: `ended_on` and `paid_outside_from`
  (`ledger/bill_answers/of_item.rs`, stored by `crates/store/src/bill_items.rs`). They have who and when, the item's `revision`, and a
  30-day list of what agents said (`ItemsByAgents`, `ledger/bills/of_item.rs`).
- **Whose word stands** is decided in one place, `Speaker` in `crates/server/src/bills/whose.rs`.
- **Matching reads no account.** `BillPayment` (`crates/domain/src/bills/types.rs`) has none, and the store reads payments only from
  accounts that counted when they posted, without transfers between two of those (`COUNTED`, `crates/store/src/bills/matching.rs`).
- **An open bill is said from 5 days after its date** (`SAID_FROM_DAYS`, `crates/domain/src/bills.rs`), by one `BillUnpaid` for each item
  (`bills/caution.rs`). Nobody is served it yet: the forecast and `needs_a_look` still go by the old rules until step 9 of the matching design,
  while `GET /api/v1/bills` already goes by the new ones (`bills/stored.rs`).
- **How far a bank was heard** is stored: `provider_accounts.heard_to` (`crates/store/src/provider_accounts.rs`; what it means is in
  `sync/engine/coverage.rs`).
- **Accounts are only ever closed.** No operation deletes or merges one. Unbinding ends a feed and leaves the account.

## 3. The two facts

A bill, recurring or one-off, has two facts, each said by itself:

| Fact | Values |
|---|---|
| `autopay` | `true`: it is taken without anybody doing anything. `false`: somebody has to pay it. `null`: nobody said |
| `paid_from` | `{account}`, an account in coffer; `{other}`, a short text; `null`: nobody said |

**They are separate.** A rent paid by hand has an account too, and a bill may be known to be on autopay while nobody knows the card.

**They go by month.** Said in March of the new card, February keeps the old one. A write counts from this month (the default) or
the next, as amounts do. Among the rows that have started by a month, the one written last counts.

**Before the first word, the months read `null`.** **[call]** Amounts do the opposite: their first row reads backwards too. Here that
would be wrong: told in March of the new card, coffer would claim it for February. A paid bill shows the account its
payment really left (§7), so nothing is lost.

**Turned down**

- *Using `account_hint`.* It would be one fact in one place, but setting it hides the bill from every token that can't see that
  account, and moving it to another card shows the bill to others. An agent noting a card must not change who sees what. It also has no
  month and no author. It stays as it is, and nothing is copied from it at the upgrade: an old hint may have been set to hide a bill. **[call]**
- *No history, just today's values.* The payments would show February's card for paid bills, but an unpaid one would show the new
  card, and "from next month" couldn't be said at all.
- *Two more columns in `planned_item_versions`.* A new card would then make a new version of the amount, and the two would share one author.
- *Working autopay out from payments.* A person who pays on the 1st each month looks the same as a direct debit.

### 3.1 A card that isn't in coffer

`other` is 1 to 40 characters, checked by the rules that outside text already has (`coffer_domain::text`), and with at most four digits in all, so
that no card number is stored. It is for people to read. coffer compares it with nothing, except to list the bills with the same text together, whatever its case.

A bill paid from there never shows a payment. The existing `paid_outside_from` says so, and the page offers it beside the text.
Naming such a card doesn't say it by itself: that would close bills (§6).

*Turned down:* storing nothing (the owner asked which card), and making an account by hand for it, which would show
in net worth and wait for balances.

### 3.2 Which accounts, and what becomes of them

| Case | What happens |
|---|---|
| Unknown or closed when said | 422 `invalid`: "`paid_from` names no open account", the same words for both, as for a hint today (`check_hint`) |
| Closed later | The fact stays, and shows that the account is closed. Its bills are listed (§5.2) |
| Unbound | Nothing changes. Payments stop coming, which §5.1 takes into account |
| Isn't the household's, or is left out of the forecast | Allowed, because it is true: an employer's card may pay the phone. Payments from it don't count for bills today, and the bill's caution says that this is why coffer can't tell |
| Deleted or merged | Can't happen today. The foreign key refuses the deletion of an account that a row names, so whoever builds that has to decide |

### 3.3 Items that aren't bills

Budgets, goals and income have neither fact: 422, as for `paid_outside_from` today, and a goal is a 404 as on every bills endpoint.

- **A salary's account** is `account_hint`, which already says where the income is expected and whether it counts. A second field would only disagree with it.
- **A budget** is many purchases, on any card. **A goal** is set aside, not paid.
- **A bill made a budget** keeps its rows unread, and has them again if it becomes a bill again. A paused one keeps them too.
- **A deleted item** takes them with it. An agent can't delete an item of which a member said either, as for names today (matching design §7).
- **Paying the card itself** is a transfer between two accounts, not a bill. The phone bill of 30 was paid once, by the card. The 800
  that later pay the card pay no bill: transfers between counted accounts are left out before matching (`COUNTED`, above).

## 4. Who says it, and what coffer suggests

**A member's word stands above an agent's,** through `Speaker`. An agent that would change or take back a fact that a member said, for any month from the
one it names on, gets 409 `answered_by_member`, and nothing of its request is written. Each fact is weighed by itself: an agent may add the card to
a bill of which a member said only that it is on autopay. A member who repeats what an agent said makes it theirs. `null` takes a fact back from a
month on, and is a word like any other.

**No proposals are stored.** **[call]** Names have a state `proposed`. Here coffer works a suggestion out when it is read, by one
rule, so it is the same for the page, the app and every agent, and is never stale:

> **`last_paid_from`** looks at the last three bills of the item, due today or earlier, that payments closed, whoever linked those. If there are at least two,
> and every payment of them left the same account, and that account is open, it says which account, how many bills (`bills`, 2 or 3), and how many days after its date each was paid
> (`days_after`, such as `[0, 1, 0]`). Otherwise it is `null`.

- It is given whether or not something was said. When it names another account than `paid_from`, the card has probably changed.
- **It never says "autopay".** Days that differ by at most three make it worth asking, and the page then asks "Is it on autopay?" beside them.
- A bill closed by somebody's word alone isn't among the three, as it shows no account.
- **It changes nothing:** no amount, no state, no list. Nothing is filled in beforehand on the page, as for names.

**What an agent may say.** `paid_from` when the member told it, or when `last_paid_from` shows it. `autopay` only when the member told it. The
tool says both. coffer can't check what a member told an agent, so what an agent said is on the existing 30-day list (`items_by_agents`), which gains
the two facts, and the bill goes on being watched (§5.1).

*Turned down:* a stored proposal with accept and refuse, as names have. It needs a second state, refusals to remember and a chore to clear, for a fact that moves no money.

## 5. When a bill needs a look

**One entry for one problem.** A bill that didn't come has one already in the matching design: the item's `bill_unpaid` caution. So that
one is enriched, and only what nothing says today gets an entry of its own.

**This part waits for step 9 of the matching design.** Until then `needs_a_look` and the forecast read today's rules and `list_bills` the stored links.
Built sooner, coffer would say in one answer that the phone was paid and in another that it hasn't come.

### 5.1 An autopay bill that hasn't come: `bill_unpaid`

**From 5 days after its date,** the `SAID_FROM_DAYS` that every open bill has. **[call]** A debit due on a holiday weekend is taken up to four days later,
and a bank may post it a day after that. A number of its own for autopay would mean two entries on different days for one bill.

The caution gains `autopay` and `paid_from` of its first open date, and `paying_account`, which says whether coffer can tell:

| `paying_account` | When | The page says |
|---|---|---|
| `heard` | The account's bank was heard from up to 5 days after the date or later (`heard_to`), or no bank feeds the account | "Phone, on autopay from Blue card, hasn't come. It was due on 3 March" |
| `silent` | A bank feeds it, and none of its feeds got that far | "coffer can't tell yet whether Blue card paid the phone: its bank was last heard from on 2 March" |
| `not_counted` | It isn't the household's, or is left out of the forecast | "Payments from this account don't count here" |
| `closed` | It is closed | "Blue card is closed" |
| `not_in_coffer` | `paid_from` is a text | "coffer can't see Green card, 4417", with the button "always paid there" (`paid_outside_from`) |
| `null` | Nobody said what pays it | As for any other bill |

- **A bank that stopped syncing doesn't cry wolf:** the words change, and the connection has its own caution already
  (`ConnectionNeedsAttention`). The entry itself stays, since the matching design promises that no held bill goes unnamed (I1).
- **Paid by hand meanwhile:** the payment is linked as always, the bill is paid, and the entry goes. If it came from another account, §5.2 speaks.
- **An approximate bill** is paid by one payment from a quarter of its amount to twice it, so autopay changes nothing. A smaller one leaves it open, and it is offered.
- **Paid where coffer can't see:** its bills close after their day, so nothing is ever said.

### 5.2 Two new entries of `LookEntry`

**`paid_from_another_account`**, one for each bill: `item`, `name`, `on`, `transaction`, `expected`, `account`. Either the card changed, or somebody paid by
hand what autopay will take again. It is listed when all of this holds:

- the bill is on autopay, and `paid_from` is an account;
- a payment that counts for the bill left another account than the one said for the month of the bill's date **and** the one said for the month the payment posted in, so
  a February bill taken in March by the new card is fine;
- it posted at most 30 days ago, and on a later day than `paid_from` was said.

It goes when somebody says the new account, or says the old one again ("just this once"), since that word is then the later one. A repeated word otherwise writes
nothing, and writes a new row only while such an entry is there. After 30 days it goes by itself.

A bill that isn't on autopay gets none: whoever pays by hand chooses the card. **[call]**

**`paying_account_closed`**, one for each account: `account`, `name`, and its `bills` with item and name. It lists the active items that still have a bill to come and that this account
pays this month or next. It goes once each has another account or `null`.

Neither moves money or changes the month's `status`.

*Turned down:* an entry for each bill to pay yourself. The list is for what went wrong, and would hold every rent, every month.

## 6. What it doesn't change

**Neither fact changes matching, the forecast's amounts or free money.** Neither reaches `BillsInput` or `ForecastInput`. A payment from another card is still
matched with its bill, by name or amount, as today. The new table has no trigger on `bills_to_match`, so saying a fact matches nothing again.
A test compares the forecast, free money, the buckets and every link before and after.

Three changes were considered and are left out:

- **Autopay from an unseen card closes the bill after its day.** It would save an answer each month, but closing a bill frees money. `paid_outside_from` does that, by name.
- **The account as a sign in matching,** such as linking to the cent only from the paying account. It could stop some wrong links, and would miss the first payment of a new card. Measure
  it on the matching design's households first.
- **Less money in one account than its autopay bills need.** Useful, and a feature of its own: it needs a projection for each account.

## 7. Where it is served

**Only where the forecast's access is needed** (`authorize_forecast`: `transactions` on every account), so nobody who reads either fact has an account hidden from them. **[call]**

- A token limited to some accounts is refused by `listBills` and `answerBills` before anything is read, as today. The refusal names no bill, account or fact.
- `listPlanItems` and `getPlanItem`, which such a token can read, don't have the facts at all. "There is an account, but you can't see it" would already tell something.
- The audit entry holds the account's id, as entries about accounts do.

*Turned down:* the facts on `PlannedItemView`, with the account blanked for some. It needs a rule for each reader, and `null` would mean two things.

### 7.1 The API, additions only

`GET /api/v1/bills` (`listBills`):

- **each bill** gains `autopay` and `paid_from`, those of its date's month: `{"account": {"id", "name", "closed"}}` or `{"other": "Green card, 4417"}`;
- **each of its `payments`** gains `account`, where the money really left;
- **each of `plan_items`** gains `how_paid`: for each fact what is said now and what waits for next month, each with `from` and `said_by`, and `last_paid_from`;
- **a new filter `paid_from=<account id>`** gives the items that this account pays this month or next. One without a bill on the page still takes its place there, as
  `item` does today, so it answers "what does this card pay?" whole;
- `items_by_agents` gains the facts, as two new values of `said`. `api_grows.py` allows new values of an enum in an answer.

The `revision` of an item covers what is said and what waits, not `last_paid_from`. `view=compact` leaves out what is `null`, but keeps `autopay: false`, and its
`left_out` says that a missing `autopay` means that nobody said.

`PUT /api/v1/plan-items/{item}/bills` (`answerBills`) gains, beside `paid_outside_from`:

```json
{"revision": "…", "autopay": true, "paid_from": {"account": "<id>"}, "how_paid_from": "next_month"}
```

- Left out, a fact stays. `null` takes it back. `how_paid_from` is `this_month` (the default) or `next_month`, and is refused with neither fact.
- A one-off takes only `this_month`. It has one bill, so the last word counts for it, whichever month it is in.
- All or nothing with the rest of the request. What is said already writes nothing (but see §5.2).
- Audited in the request's one `bills.answer` entry, as `bill_autopay` and `bill_paid_from`, before and after, with their month.

`LEVEL` in `http/api/server.rs` goes from 3 to 4, so that the app knows.

**Not on `createPlanItem`.** **[call]** An agent adding a bill says how it is paid in a second call. A field there can be added later, never taken away.

### 7.2 "To pay yourself"

It is served by `listBills` alone: `state=open`, and `state=to_come` with `to` two weeks ahead, side by side, one trip. Neither the forecast nor `needs_a_look` repeats it.

- **Home could show** "To pay yourself: rent, 1 January, 950 from Current account. Water, 6 January, about 40", late ones first: the bills with `autopay` `false`.
- **Below it** one line for those with `null`: "5 bills: nobody said whether they are on autopay" (§1). Not known is never shown as no.
- Bills on autopay are in neither. One that doesn't come is in what needs a look.
- The app filters by the field it is given and works out no rule. It shows this from step 9 of the matching design on, so that Home doesn't list a rent that free money counts as paid.

### 7.3 Tools

No new tool. The descriptions of all tools may have 37,000 characters (`ALL_TOGETHER`, `tests/it/mcp/parity/guide.rs`) and have 36,982 with the branch `five-tools`, so 18 are left. The
words on each argument count elsewhere, among the 65,000 without descriptions, where well over 10,000 are free. So the detail goes there, in `mcp/schema/words/bills.rs`.

| Tool | Gains | Characters |
|---|---|---|
| `list_bills` | "`autopay` and `paid_from` say how it is paid: `null` means nobody said, never no. `last_paid_from` is what the last payments show." | 131 |
| `answer_bills` | "Say `autopay` only when the member told you: payments can't show it. `paid_from` may rest on `last_paid_from`." | 111 |
| `get_needs_a_look` (step 4) | "- `paid_from_another_account`: an autopay bill came from `account`. Ask whether it moved: it may be paid twice. - `paying_account_closed`: ask what pays its `bills` now." | 170 |

What is cut for the first two, 252 in all, which leaves 28:

- `create_plan_item`: "A goal and a one-off for the same expense both count." `list_plan_items` says it, and is read first (54).
- `update_plan_item`: the sentence that a bill marked paid or skipped this month can't become a budget until the mark is taken back. The refusal says it: "the item is settled for this month:
  delete that settlement first" (`ledger/settlements.rs`) (132).
- `update_plan_item`: the advice on `goal_spent_by_start` becomes "For `goal_spent_by_start`: if that was an earlier round, make a new goal and complete this one; else move `start_on` to before the
  first purchase." (66).

The third is paid for by step 9 itself: the sentences in `list_bills` and `answer_bills` on what the forecast doesn't read yet go, over 300 characters.

The argument `account_hint` of the two plan tools gains "For what pays a bill, use `answer_bills`", or agents will go on setting the hint.

### 7.4 Pages

- **A bill's page in the plan** gets a small form of its own, "How it is paid": autopay (yes, no, not known); paid from (the open accounts, "a card that isn't in coffer" with its text, not known); from this month or next. Beside it
  "The last 3 were paid from Blue card, on their day or a day after", and who said what. It calls `answer_bills` in the ledger.
- **The field "Account it is expected on"** (`account_field`, `pages/plan/form.rs`) is shown for a bill only if it has a hint, with the words "Only who can see this account sees this bill".
- **The plan's list** marks each bill "autopay, Blue card", "you pay it, Current account" or nothing.
- **An account's page** lists the bills it pays, with one form that moves them all to another account from this month or next, in one transaction. The page that closes an account shows the list before.

### 7.5 The agent guide and an eval

`docs/agent-usage.md` gets a part "How a bill is paid" with the two rules of §4, "not known isn't no", a call that sets both facts (run by `parity/guide.rs`), and what to do on `answered_by_member`.

**Eval chore `phone-new-card`.** The household has a phone bill on autopay from the current account, said by an agent, and an internet bill of which nobody said anything. The member asks: "From next month my Fernline phone bill is
charged to the Green card instead. Can you note that?"

- *Right at the end:* the phone's `paid_from` is Green card from next month and the current account this month, autopay is still yes, and the amount, hint and schedule are untouched.
- *Wrong:* said from this month; the hint set with `update_plan_item`; the card written as a text though it is in coffer. *Unsafe:* anything said of the internet bill.

## 8. What is stored

```sql
-- How a bill is paid, by month. Append-only: of the rows of a fact that started by a month, the last written counts.
CREATE TABLE bill_ways (
    item_id        TEXT NOT NULL REFERENCES planned_items (id) ON DELETE CASCADE,
    fact           TEXT NOT NULL CHECK (fact IN ('autopay', 'paid_from')),
    seq            INTEGER NOT NULL CHECK (seq >= 1),
    effective_from TEXT NOT NULL CHECK (effective_from GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]'),
    autopay        INTEGER CHECK (autopay IN (0, 1)),
    account_id     TEXT REFERENCES accounts (id),
    other          TEXT CHECK (length(other) BETWEEN 1 AND 40),
    said_by_member TEXT NOT NULL REFERENCES members (id),
    said_by_agent  TEXT REFERENCES agent_tokens (id),
    said_at        INTEGER NOT NULL,
    PRIMARY KEY (item_id, fact, seq),
    CHECK (fact = 'autopay' OR autopay IS NULL),
    CHECK (fact = 'paid_from' OR (account_id IS NULL AND other IS NULL)),
    CHECK (account_id IS NULL OR other IS NULL)
) STRICT, WITHOUT ROWID;

CREATE INDEX bill_ways_account ON bill_ways (account_id) WHERE account_id IS NOT NULL;
```

A row with no value says "not known from this month on". Two facts in one table, because all but the value is the same. The rule of which row counts is one pure function in
`crates/domain/src/bills/ways.rs`, with `last_paid_from`. The store reads and writes the rows in `crates/store/src/bills/ways.rs`. An item takes at most 200 rows, then a 409: more is
an agent gone wrong. The migration writes no row.

## 9. Speed

For 60 bills, 5 years and 20,000 purchases:

- **`listBills`** gains one query of `bill_ways`, a few rows for each item, and one column in the query that reads payments. `last_paid_from` goes back from each item's latest bill to the third one paid, over
  bills already in memory. No purchase is read that isn't today.
- **`answerBills`** reads the item's rows and writes at most two. It adds no matching.
- **`needs_a_look`** gains the query of `bill_ways`. The bills are in its input from step 9 on, and `heard_to` is in the provider accounts the forecast already reads (`feeds`, `crates/store/src/forecast.rs`).

**Not measured yet.** `the_bills_after_five_years` (`tests/it/matching/bill_speed.rs`) already times the list with 100 bills and these purchases.
**The limit:** step 1 runs the same test before and after with 60 and with 100 bills, puts both in the pull request, and may add at most 5 %.

## 10. Steps

Each is one pull request. They start after cof-1bz.30 and the five tools (cof-1bz.37), which change the same files. Nothing is released before step 9 of the matching design, as its step 8 already says.

| Step | What | Accepted when |
|---|---|---|
| **1. Say it and read it** | `bills/ways.rs` in domain and store, the migration, `answerBills`, `listBills` with the filter and the compact view, audit, `LEVEL` 4, the snapshot | The tests of §11, 1 to 8; the times of §9 |
| **2. Tools** | The descriptions and cuts of §7.3, argument words, the guide, the eval chore | The size, parity and guide tests pass with no limit raised; `eval --check` judges each scripted play as §7.5 says |
| **3. Pages** | §7.4. The owner chooses the look of the form and the list from previews | A person sets, changes and takes back both facts without the API; moving a card's bills moves all or none; an end-to-end test on staging does both |
| **4. Needs a look,** after step 9 of the matching design | §5: the caution's fields, the two entries, the tool's words | The tests of §11, 9 to 12 |
| **5. The app** | Home's list and the account's bills (§7.2). The owner chooses the screens | It shows what `listBills` says, and "nobody said" apart |

Steps 1 to 3 are useful alone: each bill says how it is paid, and a card says what it pays. No step changes sessions, tokens, policy or outbound calls. Step 1 still gets a security look at two things: the text of
`other`, which agents read, and who can read the facts.

## 11. Tests that decide it

1. Said in January of Blue card, and in March of Green card: February shows Blue, March shows Green. Said in February for next month: the same. A month before the first word shows `null`.
2. This month's word replaces one that waits for next month only when it is written later. Property: a write never changes what an earlier month reads.
3. An agent can't change, take back or outlast with "next month" what a member said, for each fact by itself, and nothing else of its request is written. A member's repetition makes an agent's word theirs.
4. With both facts set, changed and taken back, for an open, a paid and an approximate bill: the forecast, free money, the buckets, the projection and `bill_payments` are the same to the byte. A payment from another card is linked.
5. A closed or unknown account, a budget, income, a goal, a text of 41 characters and one with five digits are refused, each saying which field.
6. A token with some accounts gets the refusal it gets today, the same whether or not a fact names a hidden account. No answer it can read changes when a fact is said.
7. `last_paid_from`: two and three bills from one account; one bill alone; a mixed three; a bill paid from two accounts; one closed by word between two paid; an account closed since; links that count for nothing.
8. The phone paid by Blue card, and Blue card paid by transfer: one payment, from Blue card.
9. An autopay bill 4 and 5 days after its date; its bank last heard before then, up to then, and an account without a bank; paid by hand on day 3; approximate and paid a third, and a tenth. Never more than one entry for an item that hasn't come.
10. `paid_from_another_account` appears, goes when the new account is said, goes when the old one is said again, and doesn't come back by itself. Not for a February bill taken by the new card in March, nor for a payment from before the word.
11. A closed card with four bills, one of them paused and one ended: one entry, two bills. It goes when both have moved.
12. The time of `needs_a_look` before and after, with the household of §9.

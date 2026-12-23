# Where net worth is heading

`GET /api/v1/future` (MCP `get_future`) answers "where is our net worth heading over 25
years, and when do we reach our target?". It starts from the household's real net worth and
what it really saved over the last 12 months, and answers a range in today's money.

**It isn't a prediction, a promise or advice.** It says where today's net worth and today's
saving lead if every year grows the same. Always give the range with the likely date, never
the likely date alone.

Reading it needs `read`, and `all` at `transactions` for a token with account grants, since
it sums every account. The refusal is the same whatever exists.

## The line

A line starts from `inputs.start` today. Each month it grows, is rounded to the nearest minor
unit with halves away from zero, and then takes in `inputs.monthly_saving`:

```
next month = round(this month × monthly factor) + monthly saving
```

The monthly factor is the exact twelfth root of a year's growth, so 5% means 5% a year.
Everything is worked out in whole numbers, never with floating point.

Growth is real: over inflation. So every amount is in **today's money**, and in the display
currency at today's exchange rates.

There are three lines, each with today and the same day of the next 25 years:

| Line | What it is |
|---|---|
| `likely` | The household's growth, `inputs.growth_bp`, in basis points: 500 is 5%. |
| `pessimistic` | Each month, the lowest of the values at that growth and 1.5 points either side. |
| `optimistic` | Each month, the highest of the same three. |

For a household that owns more than it owes and saves, `pessimistic` is simply 1.5 points less
growth and `optimistic` 1.5 points more. Growth applies to debt too, so for one that owes more
than it owns, more growth can be the worse case.

`target` says the first month each line is at or above the target: `likely`, `earliest` (on
`optimistic`) and `latest` (on `pessimistic`). A `null` date means **not within 25 years**: say
so, don't leave it out. `already` is true when net worth is there today.

`history` is net worth at each month's end so far, then today, by the same house rule. A day
whose total isn't known is left out.

## Defaults

| Setting | Default | Range |
|---|---|---|
| `target` | none | 1 to 10^15 minor units |
| `growth_bp` | 500 (5% a year over inflation) | -500 to 1500 |
| `monthly_saving` | what the transactions say | 10^15 minor units either way |
| `include_house` | `false` | |

`settings` is what the household chose, `null` where it didn't. `inputs` is what was used. Net
worth, the saving, the rates and the settings are read at one moment, so a sync or a new rate is
in all of an answer or in none of it.

`PATCH /api/v1/future/settings` (MCP `set_future_settings`) changes them for the whole
household. A field left out stays, and `null` returns to the default. An amount must be in the
display currency. It needs `write` and the `plan` area, and `all` at `write` for a token with
account grants. It is audited as `household.future.update`; the same settings again write
nothing, and a refused change saves nothing. **Set only what the member asked for**, and never
raise the growth or the saving to make a target look reachable.

## The house

Unless `include_house` is true, the lines leave out every account in the `illiquid` liquidity
class (a home, a vehicle, another asset that is hard to sell), every `property` whatever its
class, and every `mortgage`.
`inputs.house_left_out` is what that took out, the mortgage already subtracted.

coffer doesn't know which asset a loan is for. A car is left out while its loan stays, which
makes the answer lower. A mortgage is left out even when the home isn't recorded; then
`house_left_out` is negative, the household owes more than the lines show, and
`house_owes_more_than_its_worth` says how much.

## The monthly saving

One rule: **the saving is what crosses the edge of the accounts the lines start from**, averaged
over the last 12 complete months. Those are the household's accounts that net worth counts, less
the house while it is left out.

- **Moved between two of them: nothing.** A transfer link says the money is still there, whatever
  either side is filed as. A link stops saying so once a provider takes a side back, or revises
  the money out into money in or the reverse; what left then counts as it is filed.
- **Moved out of them: gone.** What a link says went to the house, while it is left out, is
  `inputs.monthly_to_house`: mortgage payments, mostly. What went to another account net worth
  doesn't count, such as a child's college account, is `inputs.monthly_to_uncounted`.
- **Moved in from another of the household's own accounts: never income or a refund.** Selling the
  house or drawing a loan isn't saving. Money from an account that is someone else's counts as it
  is filed.
- **With no link, what it is filed as decides**, on cash and card accounts. `income` categories
  are `inputs.monthly_income`. `expense` categories, refunds taken off and money spent on goals
  included, are `inputs.monthly_spending`, with the outflows filed nowhere. A `transfer` is
  neither, and `unlinked_transfers` says what went out that way.
- **On a loan**, interest and fees filed as an expense are spending. Money in is a payment, never a
  refund.
- **On an investment or retirement account**, nothing that comes in is income: growth covers it.
  What it pays for, filed as an expense, is spending.
- **Accounts the lines don't start from aren't read.** What they earn and spend changes nothing.
- **A charge still pending** from a complete month counts. A pending deposit doesn't.
- **What a provider took back or revised** away from its splits isn't income or a refund. A charge
  like that is left out with a caution, unless it was filed nowhere: then it is spending.
- Each currency is converted at today's rate.

So `monthly_saving` = `monthly_income` - `monthly_spending` - `monthly_to_house` -
`monthly_to_uncounted`, each rounded on its own. The amounts can differ from `get_spending`, which
reads every account and goes by categories first.

Only months wholly after the household's first transaction count, up to 12
(`inputs.saving_months`): a month the data starts in the middle of may hold a salary and none of
the bills. This month isn't over, so it never counts.

Look at these before relying on it. No caution says them.

These can make the saving read too high:

- **A sale, a loan or money from an investment account whose deposit is filed as income and isn't
  linked** counts as earned. Link the two sides.
- **Interest on savings filed as income** counts as saved, and the growth assumes it again.
- **A year that was unusual**, with a bonus or without the usual large bills, isn't what every year
  will be.
- **An account with a balance and no transactions at all**, or none for some of the months: what
  it paid then isn't known. `months_without_transactions` only counts the months when every cash
  and card account was silent.
- **An unlinked transfer in** hides one out of the same amount in the same month.
- **Money that leaves an investment account filed nowhere** is taken as a trade, so a bill it paid
  isn't spending. File it as spending or link it.
- **A transfer between two currencies whose two sides differ by up to 5%** at the day's rate counts
  as moved whole. A fee that small isn't said.
- **A card closed while the bank still owed money on it**: what was paid into it beyond its
  charges counts as saved, though net worth no longer has it. A refund that reached another
  account is counted there.

These make it read too low:

- **Deposits filed nowhere aren't income** until they are filed. `get_spending` shows them in
  `uncategorized_inflows`.
- **An employer's contribution straight into a retirement account** isn't in the saving. Set
  `monthly_saving` to include it.
- **A loan payment filed as spending and not linked** counts as spent, the part that repaid the
  loan too. Link it.
- **Fees filed as an expense on an investment account** are spent, and growth may already be
  after fees.

The member can set `monthly_saving`. It then replaces the average,
`inputs.saving_source` says `set`, and `monthly_income` and `monthly_spending` still say what
the data has.

## How far to trust it

`status` is `firm`, `provisional` with any caution, or `unavailable` with a blocker. Go by each
`kind`, and never report a `provisional` answer without its cautions.

| Blocker | What to do |
|---|---|
| `no_display_currency` | An admin has to choose one in the household's settings. |
| `no_net_worth_today` | An account has no amount today, none counts, or today isn't filled yet. `get_net_worth` says which. |

| Caution | What it means |
|---|---|
| `net_worth_provisional` | Net worth isn't firm, so neither is the start: an old balance, an old or missing rate, or another caution of `get_net_worth` over the whole history. An account that never had a balance raises it too: there, `balance_missing` names it. |
| `house_owes_more_than_its_worth` (`owed`) | The house is left out, and more is owed on it than it is worth, or its value isn't recorded. The household owes this much beyond what the lines show. |
| `loan_payments_counted_as_saved` (`monthly`) | Paid into loans the lines count, and taken as saved: the whole payments. The part that repaid the loan is saved; the interest isn't, and coffer can't tell them apart. What the loan's own account records as an expense, interest or a purchase, is spending already and isn't taken off this. |
| `moved_to_closed_accounts` (`monthly`) | Went into accounts closed since and never left them, as far as the transactions up to today say: one dated later hasn't happened. Net worth stops counting a closed account, so this isn't in the lines, while the saving takes it as still there. Link the transfer that emptied the account, or file it as spending if it was. |
| `unlinked_transfers` (`monthly`) | Left the accounts the lines start from filed as a transfer that no link says arrived, less what came in the same way in the same month. What a loan grew by, filed nowhere, is in it, and so are an investment account's trades when they are filed as transfers. Link the two sides, or file it as spending if it was. |
| `linked_transfers_differ` (`monthly`) | The two sides of linked transfers in one currency aren't equal, by this much. Both count as moved, so a fee or a slip may be missing. |
| `spending_left_out` (`monthly`) | Charges their provider removed, or revised away from their splits, so not in the spending. A revised one is at its new amount, which `get_spending`'s `left_out` isn't. |
| `possible_duplicate_inflows` (`monthly`) | Income and refunds that may be counted twice. |
| `account_started_late` (`account`, `months`) | This cash or card account's own transactions cover only the last `months` of the months averaged. What it took in and paid before isn't known, and the average is spread over all of them. |
| `months_without_transactions` (`months`) | This many of the months averaged have nothing on any cash or card account, and count as zero. |
| `transfer_link_rate_mismatch` | A transfer across currencies whose two sides disagree by more than 5% at the rate for its day, as `get_spending` says it, and here also for a brokerage or a loan. |
| `transfer_link_rate_unchecked` (`link`, `outflow`, `inflow`) | A transfer across currencies with no usable rate for its day, so nobody checked that its sides agree. |
| `saving_rate_stale` (`currency`, `rate_on`) | The latest rate for it, or for the display currency, is more than 7 days old. |
| `saving_from_fewer_months` (`months`) | The average is over fewer than 12 months. |
| `no_saving_history` | No complete month yet, so the saving is taken as zero. |
| `saving_currency_not_converted` (`currency`) | No rate for it, so what came in and went out in it isn't counted. |
| `target_in_other_currency` (`currency`) | The target was set before the display currency changed, and is ignored. |
| `saving_in_other_currency` (`currency`) | The same for the monthly saving; the data's is used. |

From `loan_payments_counted_as_saved` to `no_saving_history`, they are only said when the saving comes from the data: one the member set doesn't rest on it.

## What isn't modelled

- **Tax**, on growth, income or withdrawals.
- **Inflation**, beyond growth being over it. A saving that doesn't rise with prices is worth
  less each year than the line assumes.
- **Good and bad years.** Growth is the same every year. The range covers a lower or higher
  average, not a crash, and says nothing of how likely either end is.
- **Changes in life**: a retirement, a child, a home bought or a loan paid off.
- **What each account earns.** One growth applies to everything counted, cash included, and to
  debt. Growth on cash is usually far lower.

## A worked example

On 2027-01-15 a household has 100,000.00 USD in cash, a home worth 400,000.00 and 250,000.00
left on its mortgage. Over 2026, 5,000.00 came in each month, and 4,200.00 went out, 200.00 of
it filed nowhere. Its target is 500,000.00.

- The house is left out: `house_left_out` is 150,000.00 and `start` is 100,000.00.
- `monthly_saving` is 5,000.00 - 4,200.00 = 800.00, over 12 months. The mortgage payment is in
  the 4,200.00, filed as spending. Linked to the mortgage, it would be in `monthly_to_house`
  instead, and the saving would be the same.
- The first month at 5%: 100,000.00 × 1.004074123784 = 100,407.41, plus 800.00 is 101,207.41.

| In | `pessimistic` (3.5%) | `likely` (5%) | `optimistic` (6.5%) |
|---|---|---|---|
| 1 year | 113,253.05 | 114,818.06 | 116,382.74 |
| 10 years | 255,476.69 | 286,379.99 | 321,075.68 |
| 25 years | 616,204.20 | 807,223.13 | 1,064,741.86 |
| Reaches 500,000.00 | 2048-01-15 | 2044-08-15 | 2042-03-15 |

A good answer: "In today's money, and leaving your house out, you'd reach $500,000 somewhere
between March 2042 and January 2048, around August 2044. That assumes you keep saving $800 a
month, as you did last year, and growth of 3.5% to 6.5% a year over inflation. It isn't a
promise: tax and bad years aren't in it."

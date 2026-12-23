# coffer plan 9: the spending report

**Goal:** answer "where did the money go?" over any period: by category, group, payee or assignee, in total
and month by month, with income beside it. Spec §6.9 asks for it and nothing serves it: plan versus actual
has only categories, by month, against a plan.

Bead cof-c8b. One PR, no migration, no page. `AGENTS.md` applies.

## Behaviour

`GET /api/v1/reports/spending`, operation `getSpending`, MCP `get_spending` (`Needs::Read`). Access is plan
versus actual's: `read`, and `all` at `transactions`, decided before anything is read.

| Query | Meaning |
|---|---|
| `from`, `to` | Days, both included. Required. `from` ≤ `to`, at most 36 months. |
| `by` | `category` (default), `group`, `payee`, `assignee` |
| `monthly` | `true` adds each line's months. Default `false`. |
| `category`, `group`, `account`, `assignee` | Narrow to one of each. An unknown one is 422. |
| `limit` | Lines per currency and list, 1 to 200, default 50. The rest is summed in `other`. |

The answer has one entry per currency, never converted or added across currencies:

- `spending`: `total`, `lines`, `other`. A line has its key, name, `amount`, `count` (transactions), and
  `months` when asked. Largest first, then by name and id.
- `income`: the same shape, from `income` categories.
- `uncategorized`: count and total of outflows with no splits. Never in `spending`.
- `uncategorized_inflows`: count and total of deposits with no splits. Never in `income`. Plan versus
  actual has no such list.
- `moved_between_counted_accounts`, `left_out`, `possible_duplicate`, `not_the_households`: as plan versus
  actual says them. `not_the_households` ignores flags and leaves out goal splits.
- `partial_months`: the months the period only partly covers, or that aren't over.

Beside the currencies, `cautions` at the top level has plan versus actual's type and code
`transfer_link_rate_mismatch`. No filter narrows it.

**What counts is what plan versus actual counts,** from the fragments in `spending_sql.rs`: posted splits on
the household's accounts, net of refunds, `transfer` categories and moved money left out. One difference:
**a split linked to a goal counts in its category here**, since the question is where money went, and the
line says how much with `for_goals`.

**Payee** is the one members see, compared ignoring case and surrounding space, shown as its most recent
spelling. With no payee the description is used, and the line says `"from": "description"`. Bank and member
text is data: the MCP description says so.

**Assignee** is the member, or `null` for nobody.

## Decisions

- Its own endpoint, not a mode of plan versus actual: different question, other keys.
- No comparison with an earlier period: an agent asks twice.
- Exact `i128` sums in the domain. A total past `i64` is 422.
- A refund larger than the spending makes a negative line. It stays, last.

## Shape

- `crates/domain/src/spending.rs`: input rows, output types, grouping, ordering, `other`, months. Pure.
- `crates/store/src/spending.rs`: one read transaction, using the shared SQL fragments.
- `crates/server/src/ledger/spending.rs`, `http/api/spending.rs`, a row in `mcp/tools.rs` and its parity row.
- Docs: `docs/agent-usage.md` (section and MCP table), `AGENTS.md` crate map, README "Next", the OpenAPI
  snapshot. Spec §6.9 points here.

## Tests

- Domain: ordering, `other`, months, refunds, two currencies, overflow. Property: for any rows, `total`
  equals `lines` plus `other`, and every `by` gives the same total.
- Store: each thing left out, by itself: pending, transfer category, linked transfer, not the household's
  account, source removed, split mismatch.
- API: every query and refusal, a restricted token is 403 with the same body whatever exists, hidden or
  unknown filters are 422 alike, payee spelling, goal spending.
- **It agrees with plan versus actual:** over whole months, with goal spending taken out, each category's
  amount equals its `actual`.

# coffer agent access: permissions by area

Date: 2026-12-22. Status: permission areas chosen by the owner on 2026-12-22 (§9). Plan:
`docs/superpowers/plans/2026-12-22-coffer-08-agent-access.md`.

It extends §6.3, §6.12 and §8.2 of `2026-10-30-coffer-design.md`. Account grants don't change.

## 1. Problem

A token has a scope (`read`, `write`, `admin`) and, optionally, account grants. Both say *where* a token
may act. Neither says *what it may do there*.

- A `write` token with access to every account can delete transactions and planned items, create and run
  rules, and connect banks or remove its member's connections.
- MCP offers only a few of those as tools, but the same token works on `/api/v1`. The short tool list
  narrows what a model is offered, not what its token can do.
- Bank text reaches the model, and coffer can't tell an instruction from a description. What an injected
  instruction can reach is what the token can do.

So adding plan tools to MCP today means handing out tokens that can also delete.

## 2. Goals and non-goals

**Goals**

- A token names the areas it may change. Everything else is refused, on the API and MCP alike.
- Agents can keep the categories and the plan, review transactions, record balances and ask for a sync without a person.
- What is destructive or far-reaching needs a person, unless a token was explicitly given everything.
- One decision point: `coffer_domain::policy`.

**Non-goals**

- A queue where agents propose changes and a person approves them. Areas don't prevent adding one later.
- OAuth and access from outside the private network (§8).
- Limits per area and account together, such as "review here, balances there".

## 3. Areas

| Area | Allows | Operations |
|---|---|---|
| `review` | Categorize, split, assign, mark reviewed, edit payee and notes, settle possible duplicates, link and unlink transfers | `batchUpdateTransactions`, `updateTransaction`, `mergeTransactions`, `unmergeTransaction`, `dismissDuplicate`, `createTransferLink`, `removeTransferLink` |
| `categories` | Create, rename, regroup, reorder and archive categories and category groups | `createCategory`, `updateCategory`, `createCategoryGroup`, `updateCategoryGroup` |
| `plan` | Create and change planned items, settle or unsettle a month | `createPlanItem`, `updatePlanItem`, `settlePlanItem`, `unsettlePlanItem` |
| `balances` | Record a balance by hand, or take one back | `setBalance`, `removeBalance` |
| `sync` | Ask for a sync | `syncConnection` |

- **Reading needs no area.** Scope and grants decide it, as today.
- **An area never widens anything.** A change needs the scope, the area and today's account access. A
  planned item still needs `all` at `write`.
- **Covers** (unit 07n) join `plan` when they are built.

Everything else that writes belongs to no area: deleting a transaction or planned item, manual transactions, accounts, rules, and connections and
provider accounts. It needs a passkey session, or a token holding `everything` (§4). Operations that
need `admin` today also keep needing it.

## 4. Tokens

- A `read` token has no areas.
- A `write` or `admin` token has one or more areas, or `everything`, which is today's behaviour.
- The token form asks for areas. None is preselected, and `everything` says what it includes.
- Areas are changed as grants are: from a passkey session, by the token's member or an admin, effective at
  the next request, audited with the values before and after. They can't be emptied.
- **Existing `write` and `admin` tokens become `everything`,** so nothing stops working on upgrade. The
  token page marks them, so their owner can narrow them.
- `GET /api/v1/me` and `whoami` report the areas, so an agent knows before it tries.

## 5. Enforcement

- `coffer_domain::policy` gains `Area`, and `Actor` carries the token's areas. A session has every area.
- Each writing service call names its area, or that it has none, where it authorizes today. The handler
  and the MCP tool can't differ, because both go through that call.
- A missing area answers 403 `forbidden`: "this token isn't allowed to change the plan", and likewise for
  each area. A hidden account still answers 404 first, so the refusal reveals nothing about it.
- A test walks every writing operation in the OpenAPI document and fails unless the operation is listed
  with its area or as `everything`. A new write can't be added without deciding.
- Storage: an `agent_token_areas` table (`token_id`, `area`), like `agent_token_grants`. The migration
  gives each existing `write` and `admin` token an `everything` row. A writing token with no row is
  refused every write, never allowed.

## 6. MCP tools

New tools, each calling its operation's handler, listed only to tokens that can use them:

| Tool | Needs |
|---|---|
| `create_category`, `update_category` | `categories` |
| `create_category_group`, `update_category_group` | `categories` |
| `create_plan_item`, `update_plan_item` | `plan` |
| `settle_plan_item`, `unsettle_plan_item` | `plan` |
| `set_account_balance`, `remove_account_balance` | `balances` |
| `request_sync` | `sync` |
| `merge_transactions`, `unmerge_transaction`, `dismiss_duplicate` | `review` |
| `create_transfer_link`, `remove_transfer_link` | `review` |
| `list_transfer_candidates` | read |
| `list_connections`, `list_sync_runs` | read |
| `list_rules` | read |

- `review_transactions` needs `review` and stays as narrow as it is: it can't edit a payee or notes.
- `set_emergency_fund` keeps needing `admin`, and `everything`; `set_currency_thresholds` needs the same.
- **Never tools, whatever the token:** deletes (but for taking back a balance entered by hand, or a transfer link), rule changes and runs, bank connections, tokens,
  members and secrets. A client that needs one uses the API with a token allowed to.
- The create tools take an idempotency key as an argument, since a model retries and MCP has no header for
  it.

This settles what cof-199 left open, except the audit log and the manual exchange rates, which stay on
the API.

## 7. Order of work

1. Areas in the domain, store, token form, `me` and `whoami`, with the test over every write. Security
   review required.
2. The category tools: attaching, creating and grouping categories is the basics (owner, 2026-12-22).
3. The plan tools (cof-5mt).
4. Balance, sync and the read tools.

`docs/agent-usage.md` and `docs/threat-model.md` are updated in the change that alters each behaviour.

## 8. Later

- **OAuth**, for hosted clients. An OAuth consent would grant the same scope, areas and account grants,
  chosen on the consent page with a passkey. It also needs coffer to be reachable from the internet, which
  is a separate decision.
- **Proposals:** an agent without an area could file a change for a person to accept.

## 9. Decisions

**How much an agent may change without asking: only the areas its token names** (owner's decision,
2026-12-22). Not chosen: a person approving every change, and adding tools under today's scopes.

**Agents settle duplicates and transfers** (owner's decision, 2026-12-24, cof-1526). `review` also opens
possible duplicates and transfer links, and taking either back. A token that held `review` gains them, and
the token list, the permission form and the upgrade notes say so. With `review` alone a merge takes only two
transactions that coffer asks about, one listing the other as a possible duplicate, checked under the write
lock. Any other pair, one told apart or un-merged included, takes `everything` or a signed-in person. The
duplicate is removed. Its bank records move, and un-merging gives each a new transaction. What a merge
discards of a person's work, only when told to and at both revisions the token read, stays in the audit log
and is entered again by hand. A goal link the token can't see goes to a split of the one kept that a person
filed, that has no goal yet and that passes the checks of a person's own link (the goal's currency in the
month the one kept posted, design R8). A link the one kept has already needs nothing, and one to a goal it has
for another amount isn't added to it. What doesn't fit stays in the audit entry alone. The token is told none
of this. A duplicate without
a bank record can't be un-merged. Rules stay with `everything`, and no tool changes one.

Designer's calls, open to override:

- Existing tokens keep today's access and are marked, instead of being cut off at the upgrade.
- `review` includes payee and notes on the API but not over MCP.
- `categories` is an area of its own, apart from `review`, because a category is shared by every account.
  Nothing in it deletes: archiving keeps the splits a category already has.

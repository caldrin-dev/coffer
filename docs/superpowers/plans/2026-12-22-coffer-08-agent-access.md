# coffer plan 8: agent access by area

**Spec:** `docs/superpowers/specs/2026-12-22-coffer-agent-access-design.md`. **Rules:** `AGENTS.md`.
Units merge in order, one PR each. Each leaves `main` releasable and passes `scripts/gate.sh`.

## 08a: Areas on tokens (migration `0033`, security review required)

**Domain.** `WriteArea { Review, Categories, Plan, Balances, Sync }` and `TokenAreas`, a `Copy` set that is
either `Everything` or a set of areas, possibly empty. `Via::Agent` carries it. A session has every area.

**Default deny.** Today's write checks must refuse a token limited to areas unless the call names an area:

- `authorize(WriteHousehold | ManageConnections | ManageHousehold | RemoveConnection)`,
  `authorize_account(.., Write)`, `authorize_every_account(.., Write)` and `authorize_rule_change` need
  `Everything` from a token. New area-naming variants take a `WriteArea`. So a call site nobody looked at
  refuses, never allows.
- Order of refusals: hidden account (404), scope, area, account level.
- `DenyReason::Area { needed: Option<WriteArea> }` becomes 403 `forbidden` with fixed text per area:
  "this token isn't allowed to change the plan", and so on; `None`: "this token isn't allowed to do this".
- `ManageOwnPreferences` needs `Everything` from a token.

**Call sites that name an area.** `Review`: transaction patch and batch. `Categories`: create and change a
category or group. `Plan`: create and update a planned item, settle, unsettle. `Balances`: set a balance.
`Sync`: request a sync. Deleting a planned item names none. The check made before a create reserves its
idempotency key names the same area as the create.

**Store.** `agent_token_areas (token_id, area)`, `STRICT`, cascade on the token, `area` in the five names or
`everything`. The migration gives every existing `write` and `admin` token, revoked ones too, `everything`.
A writing token read with no row has the empty set: every write is refused. Areas load with the token in
one read, so a change applies at the next request.

**Service and pages.** Creating a token takes areas: required for `write` and `admin`, refused for `read`.
Replacing areas works as replacing grants does: a passkey session, the token's member or whoever may manage
members, 409 for a revoked or expired token, never empty, audited as `token.areas` with before and after.
The form on `/account` and the one on `/admin/members` show them. Nothing is preselected. `everything` says
what it includes and can't be combined with others. A token holding `everything` is marked in both lists.

**API.** `GET /api/v1/me` and `whoami` report `areas`: `null` for a `read` token, otherwise
`["everything"]` or the areas in a fixed order.

**MCP.** `listed_for` lists a writing tool only when the token has its area: `review_transactions` needs
`Review`; `set_emergency_fund` needs `Everything` and `admin`.

**Tests.** A table of every non-GET operation in the OpenAPI document with its area, none, or "persists
nothing" (`whatIfForecast`). The test fails for an operation missing from it. Through the real router:

- A token with every area but the needed one is refused with the fixed text, and nothing is written or
  audited. A token with only the needed one succeeds.
- An operation naming no area refuses a token holding all five and accepts `everything`.
- A hidden account answers 404 whatever the areas. An area lifts neither scope nor grants.
- The migration keeps an existing token working. A writing token without rows is refused.
- Replaced areas apply at the next request. A replayed idempotency key gives a narrowed token nothing.

**Docs.** `docs/agent-usage.md` (scopes, areas, and the MCP table, which also misses `get_free_money` and
`set_emergency_fund`), `docs/threat-model.md`, the conventions in `AGENTS.md`, the OpenAPI snapshot, and the
staging seed and e2e where they create tokens.

## 08b: Category tools

`create_category`, `update_category`, `create_category_group`, `update_category_group`, each calling its
handler and needing `Categories`, with parity rows. The create tools take an optional `idempotency_key`
argument with the header's rules and storage. Descriptions say categories are shared by every account and
that archiving keeps existing splits.

## 08c: Plan tools

`create_plan_item`, `update_plan_item` (with `effective_from`), `settle_plan_item` and
`unsettle_plan_item`, needing `Plan`, built as 08b. No delete tool.

## 08d: Balance, sync and read tools

`set_account_balance` (`Balances`), `request_sync` (`Sync`), `list_connections`, `list_sync_runs` and
`list_rules`. `set_account_balance` says a linked account's next sync can replace it.

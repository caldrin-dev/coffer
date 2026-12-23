# Let agents change only what you allow

## What changes

Each agent token gets a list of areas it may change: reviewing transactions, categories, the plan, balances and syncing. Anything outside them is refused, through the API and MCP alike. Agents then get MCP tools for those areas, starting with creating and grouping categories.

## The evidence

- A write token with access to every account can delete transactions, run rules and connect banks through the API, although MCP offers no tool for it.
- Bank text reaches the agent, and coffer can't tell a hidden instruction from a description.
- Over MCP, agents can file a transaction under a category but can't create one, group them or edit the plan.

## Your decisions

- **How much may an agent change without asking you?** Recommended: only the areas you tick on its token. The alternatives are approving every change yourself, or keeping today's permissions and adding the tools.

My calls, unless you object:

- **[call]** Existing tokens keep their access after the upgrade and are marked so you can narrow them.
- **[call]** Deletes, merges, rules and bank connections need you, or a token explicitly given everything.
- **[call]** Those actions never become MCP tools, whatever the token allows.
- **[call]** Agents outside your private network come later, because they need OAuth and a public server.

## What it costs

- Permissions have to be built before the new tools, and need a security review.
- The upgrade changes the database, so it ships in a minor release.

## Details

[Full details](2026-12-22-coffer-agent-access-design.html)

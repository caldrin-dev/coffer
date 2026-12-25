//! What a tool's schema says in place of the `OpenAPI` document's words. The document is read
//! alone, by people who write clients; a tool's schema is read under the tool's own description,
//! beside each argument's name, type and bounds, by a model that pays for every word.
//!
//! A row takes words out only where the model still reads them: in the schema's keywords, the
//! argument's name or the tool's description. A warning, a sign, a unit or a range no keyword
//! holds stays. Words without a row reach the tool as the document has them, so a new
//! sentence there is never lost, and a test fails for a row the document no longer has.

/// The document's words, on one line, and the tool's. They apply in this order, so a row may
/// count on what the ones before it took out.
pub(super) const WORDS: &[(&str, &str)] = &[
    // The schema's own keywords say it: formats, patterns, bounds, enums, `null`.
    (" (ISO 8601)", ""),
    (", written exactly `YYYY-MM-DD`", ""),
    ("UUIDv7", ""),
    ("A calendar month, written YYYY-MM.", ""),
    ("The month, written `YYYY-MM`", "`YYYY-MM`"),
    ("The calendar day.", ""),
    // No model writes a control character by choice, and the refusal of one says so.
    (", without control characters", ""),
    ("; newlines are the only control characters allowed", ""),
    (" `\"\"` is no notes.", ""),
    ("The currency, an ISO 4217 code.", ""),
    ("The unit of a recurring schedule's interval.", ""),
    (
        "How many `unit`s lie between occurrences: 1 to 999.",
        "How many `unit`s apart.",
    ),
    ("0 to 10000; by", "By"),
    ("0 to 10000.", ""),
    ("At most 50 items to add, each answering", "Each answers"),
    ("1 to 60 months: by", "By"),
    ("1 to 365 days: by", "By"),
    ("Only reviewed, or only unreviewed, transactions.", ""),
    (
        "Whether a member (or an agent) has looked at a transaction.",
        "",
    ),
    (
        "Whether a planned item takes money out or brings it in.",
        "",
    ),
    ("How long a report's periods are.", ""),
    (
        "1 to 100 characters of the description",
        "Part of the description",
    ),
    // The argument's name says it.
    ("The account's id.", ""),
    ("The transaction's id.", ""),
    ("The planned item's id.", ""),
    ("The connection's id.", ""),
    ("The category's id.", ""),
    ("The category group's id.", ""),
    ("The cover's id.", ""),
    ("The link's id.", ""),
    ("The transaction to change.", ""),
    // What the whole body is: the tool's description begins with it.
    ("A planned item to create.", ""),
    ("Changes to a planned item. An absent", "An absent"),
    (
        "A planned item to imagine, checked like a stored one but for the optional category.",
        "",
    ),
    (
        "A forecast with other settings, and with items that are not in the plan.",
        "",
    ),
    ("A category to create.", ""),
    (
        "Changes to a category; absent (or `null`) fields stay as they are.",
        "`null` leaves a field as it is.",
    ),
    ("A category group to create.", ""),
    (
        "Changes to a category group; absent (or `null`) fields stay as they are.",
        "`null` leaves a field as it is.",
    ),
    ("The settings to change. A field", "A field"),
    (
        "The thresholds of one currency to change. A field",
        "A field",
    ),
    ("One currency's emergency fund to set.", ""),
    ("A manual balance for one day.", ""),
    ("How a month is settled.", ""),
    ("A cover to make for this month.", ""),
    ("Two transactions to link.", ""),
    ("The question a dismissal answers.", ""),
    ("A transaction to merge into the one named in the path.", ""),
    ("A source record to move into a transaction of its own.", ""),
    ("Changes to several transactions, applied together.", ""),
    (
        "One operation of `review_transactions`: only what a review changes.",
        "",
    ),
    // Amounts: every tool taking one closes its description with how to read them.
    (
        "An amount: an integer number of minor units and its ISO 4217 currency. Negative is \
         money out of the account.",
        "",
    ),
    ("`-1234` USD is -12.34 USD.", ""),
    (
        "An active ISO 4217 currency code; its exponent gives the minor unit (USD 2, JPY 0).",
        "ISO 4217. Its minor unit differs: USD has 2 decimals, JPY 0.",
    ),
    ("A positive magnitude, 1", "Positive, 1"),
    (": `direction` says which way the money goes", ""),
    (
        "This part in the transaction currency's minor units, with the transaction's sign \
         convention; never zero.",
        "In minor units, with the transaction's sign; never zero.",
    ),
    (
        "A fixed amount in the currency's minor units, 0 to 10^15.",
        "In the currency's minor units.",
    ),
    // Lists and their filters.
    ("The `next` cursor of the previous page.", ""),
    (
        "The most balances to return, clamped to 1 to 200.",
        "1 to 200.",
    ),
    ("The most runs to return, clamped to 1 to 200.", "1 to 200."),
    (
        "The most to return, clamped to 1 to 200 (default 50). An agent asks for 100 at most: a \
         longer answer may be cut.",
        "1 to 200 (default 50). Ask for 100 at most: a longer answer may be cut.",
    ),
    ("Only days on or after this one.", ""),
    ("Only days before this one.", ""),
    ("Only transactions posted", "Posted"),
    (
        "Only transactions whose `person` is this member (an id), or no member (`none`).",
        "Whose `person` is this member's id, or `none`.",
    ),
    (
        "Only transactions with a split in one of these categories: 1",
        "With a split in one of these categories: 1",
    ),
    ("Only transactions with this flag.", ""),
    (
        "Something about a transaction that needs a person's attention.",
        "",
    ),
    ("Only these accounts: 1", "1"),
    (
        "Only pending (`true`) or only posted (`false`) transactions.",
        "`true`: only pending; `false`: only posted.",
    ),
    ("Only signed amounts of at least", "At least"),
    ("Only signed amounts of at most", "At most"),
    ("this many minor units", "this many signed minor units"),
    ("only transactions with", "only with"),
    ("; `%`, `_` and `\\` match literally", "; no wildcards"),
    // Reports.
    (", as is any hypothetical item dated before that day", ""),
    (
        "A `from` after today, or after `to`, is refused with 422.",
        "After today, or after `to`, it is refused.",
    ),
    (
        "Whether each account's own points are answered too, by default `true`.",
        "By default `true`.",
    ),
    (
        "`day`, `week` (ending on Sunday) or `month`, the default.",
        "By default `month`; a `week` ends on Sunday.",
    ),
    ("The last day, included: at", "At"),
    ("What each line stands for, by", "By"),
    (
        "Whether to answer each currency's line day by day. `false` leaves every `days` empty and \
         changes nothing else, for a much shorter answer.",
        "",
    ),
    // The plan.
    ("When a planned item falls due.", ""),
    (
        "The k-th occurrence is `anchor_on + k × every unit`, so a month-end anchor clamps \
         without drifting.",
        "A month-end `anchor_on` clamps to shorter months without drifting.",
    ),
    ("A single date.", ""),
    ("A sinking fund, set aside linearly", "Set aside evenly"),
    (
        "A planned outflow's bucket, deciding what may cover an overspend: never must pay, and \
         saving toward only when a person chooses.",
        "`must_pay` money never covers an overspend, `saving_toward` only when a person chooses.",
    ),
    (
        "The tier of an outflow, by the same rules and defaults as a planned item's: a",
        "As in `create_plan_item`. A",
    ),
    (
        "Its type never changes once it exists.",
        "Its `type` can't change later.",
    ),
    (
        "; not archived, nor in an archived group",
        ", neither it nor its group archived",
    ),
    (
        "From when `category`, `amount`, `direction`, `spending`, `tier` and `schedule` change: \
         `this_month` (the default), `next_month` (only on a recurring item), or a month written \
         `YYYY-MM` that is this month or next. A past month's plan and dates never change, so any \
         other month is refused, and so is a change",
        "`next_month` only on a recurring item. Any other month is refused, and so is a change",
    ),
    (
        "A bill already paid stays paid when its amount changes; a new",
        "A new",
    ),
    (" Ignored when none of those six changes.", ""),
    (
        "How a planned item's month was settled: `paid` some way the forecast can't see, or \
         `skipped`. The forecast treats both alike.",
        "",
    ),
    (
        "`paid` for money gone some way the forecast can't see, `skipped` for money that won't \
         go. The forecast treats them alike.",
        "`skipped` is for money that won't go.",
    ),
    ("One currency's target, as the API lists it.", ""),
    ("The currency the target is kept in and applies to.", ""),
    ("How much of it to keep untouched.", ""),
    (
        "This many months, 1 to 60, of the currency's planned recurring outflows whose tier is \
         must pay or essentials.",
        "Of the currency's planned recurring `must_pay` and `essentials` outflows.",
    ),
    ("Where a cover takes its money from.", ""),
    (
        "Where the money comes from: another bucket or a goal, by its planned item, or the \
         emergency fund of the amount's currency.",
        "",
    ),
    (
        "Whether a person said to take it from a goal or the emergency fund, which needs `true`. \
         By",
        "By",
    ),
    // Categories.
    (
        "What a category counts: spending, income, or money moving between the household's own \
         accounts.",
        "",
    ),
    ("The group to create it in.", ""),
    ("Moves the category to this group.", ""),
    ("`true` archives the category, `false` restores it.", ""),
    ("`true` archives the group, `false` restores it.", ""),
    // Reviews and pairs of transactions.
    ("The `revision` you read. Always", "Always"),
    ("a member's id, or `automatic`", ""),
    (
        "Who bought it: an active member,",
        "Who bought it: an active member's id,",
    ),
    (
        "`reviewed` records who reviewed it (unless it already was); `unreviewed` forgets the \
         reviewer.",
        "`unreviewed` forgets who reviewed it.",
    ),
    ("1 to 200 operations, each naming", "1 to 200, each naming"),
    ("One categorized part of a transaction's amount.", ""),
    (" and records who categorized it", ""),
    (
        "Each is written `{category, minor_units}`, with the transaction's sign, as",
        "Each is `{category, minor_units}`, as",
    ),
    (
        "The `revision` the transaction named in the path had when it was read: if it has changed \
         since, this is a 409",
        "The `revision` you read of `transaction_id`: if it changed since, this is a 409",
    ),
    (
        "The leg with money coming into its account, on another account.",
        "",
    ),
    ("The leg with money going out of its account.", ""),
    ("One of the transaction's `sources`, not its only one.", ""),
    (
        "The transaction's `duplicate_candidates`, as read when the question was put to whoever \
         answers it: all of them, in any order.",
        "All of its `duplicate_candidates`, as you read them, in any order.",
    ),
];

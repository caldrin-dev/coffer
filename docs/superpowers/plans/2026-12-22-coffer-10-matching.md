# Plan 10: match a fetch as a whole (cof-ij1, cof-bqs)

**Goal:** every purchase is kept exactly once, whichever provider reports it, in whatever order,
and when one provider takes over from another. Anything truly unclear is flagged, never silent.

**Why:** records are matched one at a time, in the provider's order. On a realistic household that
loses a purchase (a new one takes a pending transaction that the next record names as its own),
doubles tipped bills silently while two providers report, doubles every repeated fare or coffee
when a second provider starts, and gives a vanished hold's transaction to another shop's purchase.

**Replaces** spec §8.4 "Matching v1" (`2026-10-30-coffer-design.md`), its first three paragraphs.
What §8.4 says about owners of imported fields stays. No migration: known sources stay where they are.

## Rules (matching v2)

Terms. The *key* is v1's description key. A *candidate* is an imported transaction of the account
within 4 days of the record that has no live source from the record's connection. *Own hold*: a
candidate that is still pending, whose sources are all pending, and at least one of which is a
vanished record of the record's own connection. *Live* and *vanished* are as in v1.

A fetch's records for one account are placed together, in these steps. A transaction takes at most
one new record of a fetch, and a record goes to at most one transaction.

- **M1 Known records** (same connection and provider id) update their source, as in v1.
- **M2 Named replacements.** A record naming the one it replaces joins that one's transaction,
  before anything is guessed. If that transaction already has a live source of this connection, or
  another record of the fetch took it, the record goes on to M3.
- **M3 Same amount, same non-empty key.** Records and candidates of one amount and key are paired
  one for one: as many pairs as the 4 days allow, then the fewest days apart in total, then the
  earliest first. This includes several alike. What is left over on the records' side had no
  purchase of its own to join, so it goes on, unflagged by this step.
- **M4 A hold that posted with another amount.** A posted record and an own hold with the same
  non-empty key and an amount within 20 % of the hold's. They pair when each is the other's only
  such match. Otherwise the record becomes new, flagged with the holds it may be.
- **M5 Same amount, another description.** Providers word one purchase differently, so a record and a
  candidate that are each other's only same-amount match pair. Not for an own hold when both keys
  are non-empty and differ: one provider's hold at one shop isn't its purchase at another. That record
  becomes new, and is flagged with the hold only if the hold stays (it holds what a person did).
  Several possible matches: new, flagged with them.
- **M6 The rest** is new, and offered to the rules. A record beside its other form (pending beside
  posted, either way round, same amount, or same key within 20 % of the pending amount) is flagged,
  **whichever connection reports the other form**.

Then vanished sources are removed, as in v1.

**The order of the records in a fetch never changes the result.**

Changed while building, each for a case the rules above got wrong (spec §8.4 has the result):

- **M2:** the live source that stops a record is one *other than* the record it names, which may
  still be reported beside it. A record naming one that is new in the same fetch brings it along.
- **M3** pairs a posted record with its connection's own vanished hold first, then posted with
  posted and pending with pending, then the rest. By days alone, one provider's posted fare took
  the other's pending one, and a fare showed another's day (found by the realistic household).
- **M3 to M5** also read the key of the connection's own vanished record, since the transaction may
  show another provider's words.
- **M4 and M5** are weighed together: a bill that fits its hold and, exactly, another provider's
  transaction would otherwise double silently.
- **M5** also keeps another shop's purchase from a pending transaction with no source left. A bill
  that could be its tipped form is flagged with it.
- **M4** pairs posted records only, as written; v1 also let another hold join. That hold is flagged
  with the one it may replace, if that one stays.
- A hold that takes a new amount under its own id, or as named, is flagged with another provider's
  transaction of that amount.

Changed after the review of the code (spec §8.4 has the result):

- **M5** keeps another shop's purchase from anything the connection itself reported and
  dropped, pending or posted, and from anything nobody reports any more, not only from holds.
- **M6** reads the form the record's own connection lists first. A posted record that took its
  connection's hold is not flagged with another pending record of that connection.
- **M7** is new: alike purchases that could have been paired with one transaction fewer are
  flagged, whether a removal, a later date or a later fetch left them so, also across two
  shops' purchases of one amount, and when only the transaction between them changed.
- A transaction is flagged with the 20 nearest others at most.
- A record that brings a new hold along is flagged with what that hold may be.

## Work

1. **Domain** (`crates/domain/src/matching.rs`, split if it nears 800 lines): a pure function placing
   a whole fetch: records and candidates in, one decision per record out, with the hold that was
   passed over where M5 needs it. v1's `decide` goes; nothing keeps two versions of the rules.
   Unit tests for M2 to M6, and property tests: order never matters; no transaction gets two records;
   a decision never pairs beyond 4 days; n alike records against n alike candidates pair fully when
   the days allow.
2. **Apply** (`crates/server/src/sync/apply.rs`, and wherever held records are placed when an account
   is bound): place a fetch with that function. Read candidates once for the fetch, not per record,
   if that stays simple. Keep every audit entry, flag, ownership and rule behaviour of v1 not named
   above.
3. **Tests that show the bugs first**: the five reproductions, as real tests in
   `crates/server/tests/it/matching/`, seen failing.
4. **Realistic household**: put back what it avoids: the hold at 500, notes on repeated purchases,
   and the swap comparing every purchase, not only those `told_apart`. What stays left out is only
   what these rules flag on purpose, and the test says which and counts them.
5. **Docs**: spec §8.4 rewritten as v2 with these rules; AGENTS.md crate map; doc comments;
   `docs/agent-usage.md` where it explains possible duplicates.

## Known limits, stated in the spec

- Two purchases of one amount and key, one reported only by each provider, within 4 days, join. v1 did
  the same. When a provider later reports its missing one, it becomes a transaction of its own.
- Two tipped bills at one place whose holds fit both are flagged for a person.

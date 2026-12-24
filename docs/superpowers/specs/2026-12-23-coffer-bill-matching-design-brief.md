# Coffer remembers which payment paid which bill

## What changes

Today coffer guesses again at every read which bills are paid, and unpaid ones can disappear without a word. In the new design it stores the answer: a bill stays open until a payment is linked to it, or someone says it was paid another way, skipped or ended. You confirm once which name on your bank statement belongs to each bill, and coffer links the payments from then on.

## The evidence

Measured on 800 made-up households over a year. Real bank texts are not tested yet.

- Never-paid bills that disappear without a word: 93 % today, 1 to 2 % in the new design, or 13 % if one answer in ten is wrong.
- Days with a needless warning, answering weekly: 26 % today, 5 to 12 % in the new design once names are confirmed, for 15 to 21 answers a year.
- If nobody confirms or answers anything, it is noisier than today: 61 % of days against 45 %.

## Your decisions

- **1. Who confirms the name for a bill?** Recommended: only you, once, in a form on the existing plan page. An agent can suggest that "edf" is the electricity, but a wrong name would keep closing the wrong bill. If agents could confirm, you would have no setup to do.
- **2. When an agent says a bill was skipped or paid another way, does it count at once?** Recommended: yes, and coffer reports it for 30 days. The stricter choice waits for you each time.
- **3. May I check your real bank descriptions before building?** Recommended: yes. I would read a local copy of coffer's database and report only counts, such as "14 of 19 bills have a clear name", then delete the copy. If most names are unclear, the design changes first.

Decided by me, open to change:

- **[call]** With a confirmed name, a payment of 90 % or more closes the bill. Below that, the rest stays owed.
- **[call]** An unanswered bill is held out of free money for 60 days, then only listed. It stays held if a later one was paid.
- **[call]** Bills from before the month before the upgrade count as history.
- **[call]** The patched version of today's rule is dropped.

## What it costs

- About ten pull requests before 0.5.0. Free money and past months' figures can change when the new rule takes over.
- The change breaks some API answers about bills, so agents need the new guide.
- A payment up to a tenth short closes the bill, and the difference shows only on that bill.

## Details

[Full details](2026-12-23-coffer-bill-matching-design.html)

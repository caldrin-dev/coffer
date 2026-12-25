//! What isn't known stays out of every part: each story has something missing or late, and
//! states what the household can still be told.

use coffer_domain::ids::TransactionId;
use coffer_domain::transactions::TransactionFlag;

use super::*;

const NOVEMBER: &str = "from=2026-10-31&to=2026-11-02";

fn earned_between(line: &Value) -> [&Value; 2] {
    [&line["earned_from"], &line["earned_to"]].map(|amount| &amount["minor_units"])
}

fn cautions(answer: &Value) -> Vec<&str> {
    let list = answer["cautions"].as_array().unwrap();
    list.iter()
        .map(|one| one["kind"].as_str().unwrap())
        .collect()
}

impl Story {
    /// `later` may be `first` again, as a sync says it.
    async fn doubted(&self, later: &str, first: &str) {
        let id = |text: &str| text.parse::<TransactionId>().unwrap();
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.set_flag(id(later), TransactionFlag::PossibleDuplicate, true)
            .await
            .unwrap();
        tx.add_duplicate_candidates(id(later), &[id(first)])
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn close(&self, holder: AccountId, on: &str) {
        self.world.at(on);
        let closed = json!({"closed": true});
        self.world.patch_holding(holder, &closed).await;
        self.world.at(super::super::TODAY);
    }
}

/// Shares bought with cash already inside: the balance didn't move, and nothing was earned.
#[tokio::test]
async fn an_unfiled_purchase_inside_an_investment_earns_nothing() {
    let story = story().await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 1_000_000), (LAST, 1_000_000)])
        .await;
    story.pay(brokerage, "2026-10-10", -400_000, None).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(&answer, &[]);
    assert_eq!(answer["status"], "provisional");
    let line = investment(&answer, brokerage);
    assert_eq!(split(line), [0, 0, 0]);
    // Unless it was withdrawn and as much was earned.
    assert_eq!(earned_between(line), [0, 400_000]);
    assert_eq!(line["status"], "provisional");
}

/// A dividend nobody filed takes 5 off what is known to be earned, and no more.
#[tokio::test]
async fn an_unfiled_dividend_leaves_the_rest_earned() {
    let story = story().await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 5_000_000), (LAST, 6_000_000)])
        .await;
    story.pay(brokerage, "2026-10-10", 500, None).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(
        &answer,
        &[
            ("total", 1_000_000),
            ("earned", 999_500),
            ("not_explained", 500),
        ],
    );
    let line = investment(&answer, brokerage);
    assert_eq!(split(line), [0, 999_500, 500]);
    assert_eq!(earned_between(line), [999_500, 1_000_000]);
}

/// 10,000 from checking to the brokerage, each side filed as a transfer or not at all, and no
/// link: nobody saved anything, and both sides say what is missing.
#[tokio::test]
async fn an_unlinked_move_into_an_investment_is_not_saved() {
    for unfiled in [false, true] {
        let story = story().await;
        let checking = story
            .holding("checking", "USD", &[(FROM, 2_000_000), (LAST, 1_000_000)])
            .await;
        let brokerage = story
            .holding("brokerage", "USD", &[(FROM, 3_000_000), (LAST, 4_000_000)])
            .await;
        let transfer = Some(&story.transfer);
        let sent = if unfiled { None } else { transfer };
        story.pay(checking, "2026-10-10", -1_000_000, sent).await;
        story
            .pay(brokerage, "2026-10-12", 1_000_000, transfer)
            .await;

        let answer = story.change(OCTOBER).await;

        assert_parts(
            &answer,
            &[
                ("paid_in_unlinked", 1_000_000),
                ("not_explained", -1_000_000),
            ],
        );
        let sent = if unfiled {
            "not_filed"
        } else {
            "transfer_not_linked"
        };
        assert_eq!(reasons(&answer), [sent]);
        assert_eq!(split(investment(&answer, brokerage)), [1_000_000, 0, 0]);
    }
}

/// 4,000 left checking and 10,000 reached the pension, neither linked: each is said whole, and
/// neither is taken off the other.
#[tokio::test]
async fn what_left_one_account_is_not_netted_against_what_reached_an_investment() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 2_000_000), (LAST, 1_600_000)])
        .await;
    let pension = story
        .holding("retirement", "USD", &[(FROM, 3_000_000), (LAST, 4_000_000)])
        .await;
    let transfer = Some(&story.transfer);
    story.pay(checking, "2026-10-10", -400_000, transfer).await;
    story.pay(pension, "2026-10-12", 1_000_000, transfer).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(
        &answer,
        &[
            ("total", 600_000),
            ("paid_in_unlinked", 1_000_000),
            ("not_explained", -400_000),
        ],
    );
    assert_eq!(reasons(&answer), ["transfer_not_linked"]);
    assert_eq!(answer["status"], "provisional");
}

/// 1,000 EUR left savings and 1,150 USD reached the brokerage: only their link is missing.
#[tokio::test]
async fn an_unlinked_move_into_another_currency_is_not_saved() {
    let story = story().await;
    let days = [(FROM, "1.1"), ("2026-10-15", "1.15"), (LAST, "1.1")];
    story.world.rates("USD", &days).await;
    let savings = story
        .holding("savings", "EUR", &[(FROM, 500_000), (LAST, 400_000)])
        .await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 100_000), (LAST, 215_000)])
        .await;
    let transfer = Some(&story.transfer);
    story.pay(savings, "2026-10-15", -100_000, transfer).await;
    story.pay(brokerage, "2026-10-15", 115_000, transfer).await;

    let answer = story.change(OCTOBER).await;

    // Total: 6,500 before, 6,550 after. What left savings is at the last day's rate.
    assert_parts(
        &answer,
        &[
            ("total", 5_000),
            ("paid_in_unlinked", 115_000),
            ("not_explained", -110_000),
        ],
    );
}

/// The move left checking on the last day of October and arrived in November, with no link.
#[tokio::test]
async fn an_unlinked_move_across_the_edge_is_saved_in_neither_month() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 900_000), (LAST, 700_000)])
        .await;
    let brokerage = story
        .holding(
            "brokerage",
            "USD",
            &[(FROM, 100_000), (LAST, 100_000), ("2026-11-02", 300_000)],
        )
        .await;
    let transfer = Some(&story.transfer);
    story.pay(checking, LAST, -200_000, transfer).await;
    story.pay(brokerage, "2026-11-02", 200_000, transfer).await;

    let october = story.change(OCTOBER).await;
    let november = story.change(NOVEMBER).await;

    let left = [("total", -200_000), ("not_explained", -200_000)];
    assert_parts(&october, &left);
    let arrived = [("total", 200_000), ("paid_in_unlinked", 200_000)];
    assert_parts(&november, &arrived);
}

/// Its transactions begin in December: they say nothing of October, then or later.
#[tokio::test]
async fn a_first_transaction_after_the_period_explains_nothing_in_it() {
    let story = story().await;
    let brokerage = story
        .world
        .holding_with("Entered by hand", "brokerage", "USD", json!({}))
        .await;
    for (on, minor) in [(FROM, 10_000_000), (LAST, 13_000_000)] {
        story.world.balance(brokerage, on, minor).await;
    }
    let before = story.change(OCTOBER).await;

    let transfer = Some(&story.transfer);
    story.pay(brokerage, "2026-11-02", 1_000, transfer).await;
    let after = story.change(OCTOBER).await;

    for answer in [before, after] {
        let unknown = [("total", 3_000_000), ("not_explained", 3_000_000)];
        assert_parts(&answer, &unknown);
        assert_eq!(reasons(&answer), ["balances_only"]);
        assert_eq!(investment(&answer, brokerage)["paid_in"], Value::Null);
    }
}

/// 2,000 sent on the last day of October, 1,500 of which the mortgage takes off in November.
#[tokio::test]
async fn a_loan_payment_across_the_edge_is_on_its_way() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 800_000)])
        .await;
    let mortgage = story
        .holding(
            "mortgage",
            "USD",
            &[
                (FROM, -20_000_000),
                (LAST, -20_000_000),
                ("2026-11-02", -19_850_000),
            ],
        )
        .await;
    story
        .moved((checking, LAST), (mortgage, "2026-11-02"), 200_000)
        .await;

    let october = story.change(OCTOBER).await;
    let november = story.change(NOVEMBER).await;

    let left = [("total", -200_000), ("on_its_way", -200_000)];
    assert_parts(&october, &left);
    assert_parts(
        &november,
        &[
            ("total", 150_000),
            ("saved", -200_000),
            ("paid_down", 150_000),
            ("on_its_way", 200_000),
        ],
    );
}

/// The new brokerage counts from its first balance, on the day the money arrives.
#[tokio::test]
async fn a_move_to_an_account_awaiting_its_first_balance_is_on_its_way() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 200_000)])
        .await;
    let brokerage = story
        .world
        .holding_with("New", "brokerage", "USD", json!({}))
        .await;
    story.world.balance(brokerage, "2026-11-01", 800_000).await;
    story
        .moved((checking, LAST), (brokerage, "2026-11-01"), 800_000)
        .await;

    let october = story.change(OCTOBER).await;
    let november = story.change(NOVEMBER).await;

    let left = [("total", -800_000), ("on_its_way", -800_000)];
    assert_parts(&october, &left);
    let arrived = [("total", 800_000), ("on_its_way", 800_000)];
    assert_parts(&november, &arrived);
}

#[tokio::test]
async fn closing_the_last_account_keeps_the_parts() {
    let story = story().await;
    let savings = story.holding("savings", "USD", &[(FROM, 80_000)]).await;
    story.close(savings, "2026-10-10").await;

    let answer = story.change(OCTOBER).await;

    let closed = [("total", -80_000), ("added_or_closed", -80_000)];
    assert_parts(&answer, &closed);
    assert_eq!(answer["closing"]["nothing_counted"], true);
}

/// Dated after the closing, by a transaction or by a balance: it held 800 when it closed.
#[tokio::test]
async fn what_posts_after_an_account_closed_is_flagged_and_changes_nothing() {
    for balance_too in [false, true] {
        let story = story().await;
        story
            .holding("checking", "USD", &[(FROM, 5_000), (LAST, 5_000)])
            .await;
        let savings = story.holding("savings", "USD", &[(FROM, 80_000)]).await;
        let food = Some(&story.food);
        story.pay(savings, "2026-10-20", -20_000, food).await;
        if balance_too {
            story.world.balance(savings, "2026-10-20", 60_000).await;
        }
        story.close(savings, "2026-10-10").await;

        let answer = story.change(OCTOBER).await;

        let closed = [("total", -80_000), ("added_or_closed", -80_000)];
        assert_parts(&answer, &closed);
        assert_eq!(cautions(&answer), ["posted_after_closing"]);
        assert_eq!(answer["status"], "provisional");
    }
}

/// 500 arrived once and is listed twice: nothing was lost.
#[tokio::test]
async fn a_contribution_that_may_be_listed_twice_is_no_loss() {
    let story = story().await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 100_000), (LAST, 150_000)])
        .await;
    let transfer = Some(&story.transfer);
    let first = story.pay(brokerage, "2026-10-10", 50_000, transfer).await;
    let again = story.pay(brokerage, "2026-10-11", 50_000, transfer).await;
    story.doubted(&again, &first).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(&answer, &[("total", 50_000), ("paid_in_unlinked", 50_000)]);
    assert_eq!(cautions(&answer), ["possible_duplicate"]);
    let line = investment(&answer, brokerage);
    assert_eq!(split(line), [50_000, 0, 0]);
    // Unless both are real, and 500 was lost.
    assert_eq!(earned_between(line), [-50_000, 0]);
}

/// The same with the copy that is flagged linked: then it is the other that may be it again.
#[tokio::test]
async fn a_linked_copy_is_the_one_that_counts() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 100_000), (LAST, 50_000)])
        .await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 100_000), (LAST, 150_000)])
        .await;
    let transfer = Some(&story.transfer);
    let first = story.pay(brokerage, "2026-10-10", 50_000, transfer).await;
    let again = story.pay(brokerage, "2026-10-11", 50_000, transfer).await;
    let sent = story.pay(checking, "2026-10-10", -50_000, transfer).await;
    story.doubted(&again, &first).await;
    story.link(&sent, &again).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(&answer, &[]);
    assert_eq!(split(investment(&answer, brokerage)), [50_000, 0, 0]);
}

/// 500 arrived once, is listed twice, and each copy is linked with a payment of its own: the
/// second link holds only if the copy is real. Whichever copy the sync flagged, and whether or
/// not a linked transaction has a category.
#[tokio::test]
async fn two_linked_copies_of_a_contribution_count_once() {
    for (flag_second, categorized) in [(true, true), (false, true), (true, false)] {
        let story = story().await;
        let checking = story
            .holding("checking", "USD", &[(FROM, 200_000), (LAST, 100_000)])
            .await;
        let brokerage = story
            .holding("brokerage", "USD", &[(FROM, 100_000), (LAST, 150_000)])
            .await;
        let category = categorized.then_some(&story.transfer);
        let mut copies = Vec::new();
        for day in ["2026-10-10", "2026-10-11"] {
            let sent = story.pay(checking, day, -50_000, category).await;
            let arrived = story.pay(brokerage, day, 50_000, category).await;
            story.link(&sent, &arrived).await;
            copies.push(arrived);
        }
        let (flagged, other) = if flag_second { (1, 0) } else { (0, 1) };
        story.doubted(&copies[flagged], &copies[other]).await;

        let answer = story.change(OCTOBER).await;

        assert_parts(&answer, &[("total", -50_000), ("not_explained", -50_000)]);
        assert_eq!(
            reasons(&answer),
            ["transfer_not_linked", "possible_duplicate"]
        );
        assert_eq!(cautions(&answer), ["possible_duplicate"]);
        let line = investment(&answer, brokerage);
        assert_eq!(split(line), [50_000, 0, 0]);
        assert_eq!(earned_between(line), [-50_000, 0]);
    }
}

/// A card closed owing 500, in the period or before it, and paid on the 10th. It stopped
/// counting then, so a purchase and its refund after that are in no part.
#[tokio::test]
async fn a_closed_card_counts_until_it_is_paid() {
    for closed_on in ["2026-10-05", "2026-09-20"] {
        let story = story().await;
        let checking = story
            .holding("checking", "USD", &[(FROM, 100_000), (LAST, 50_000)])
            .await;
        let paid = "2026-10-10";
        let balances = [(EARLIER, -50_000), (paid, 0), ("2026-10-20", 0)];
        let card = story.holding("credit_card", "USD", &balances).await;
        story.moved((checking, paid), (card, paid), 50_000).await;
        let food = Some(&story.food);
        story.pay(card, "2026-10-12", -20_000, food).await;
        story.pay(card, "2026-10-13", 20_000, None).await;
        story.close(card, closed_on).await;

        let answer = story.change(OCTOBER).await;

        assert_parts(&answer, &[]);
        assert_eq!(reasons(&answer), Vec::<&str>::new());
        assert_eq!(cautions(&answer), ["posted_after_closing"]);
    }
}

/// 10,000 left checking before the period and reached a brokerage whose balance was still the
/// one of the month's start: it isn't saved because only one side is in the period.
#[tokio::test]
async fn money_sent_before_a_stale_balance_is_not_saved() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 1_000_000)])
        .await;
    let brokerage = story
        .holding("brokerage", "USD", &[(EARLIER, 100_000), (LAST, 1_100_000)])
        .await;
    let transfer = Some(&story.transfer);
    story
        .pay(checking, "2026-09-15", -1_000_000, transfer)
        .await;
    story
        .pay(brokerage, "2026-09-16", 1_000_000, transfer)
        .await;

    let answer = story.change(OCTOBER).await;

    let arrived = [("total", 1_000_000), ("paid_in_unlinked", 1_000_000)];
    assert_parts(&answer, &arrived);
}

/// A token that reads checking's balances alone can't know that the 5,000 the brokerage got
/// had left it.
#[tokio::test]
async fn a_token_without_the_sending_accounts_transactions_is_told_of_no_saving() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 1_000_000), (LAST, 1_000_000)])
        .await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 100_000), (LAST, 600_000)])
        .await;
    let (income, transfer) = (Some(&story.income), Some(&story.transfer));
    story.pay(checking, "2026-10-05", 500_000, income).await;
    story.pay(checking, "2026-10-10", -500_000, transfer).await;
    story.pay(brokerage, "2026-10-10", 500_000, transfer).await;
    let grants = vec![on(checking, Balances), on(brokerage, Transactions)];
    let half = story.world.token(Scope::Read, grants).await;

    let (_, text) = story.asked(&half, OCTOBER).await;

    let answer: Value = serde_json::from_str(&text).unwrap();
    let arrived = [("total", 500_000), ("paid_in_unlinked", 500_000)];
    assert_parts(&answer, &arrived);
}

/// The brokerage sent 1,000, and a new account got 500 of it before its first balance.
#[tokio::test]
async fn a_withdrawal_to_an_account_that_arrives_is_not_saved() {
    let story = story().await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 500_000), (LAST, 400_000)])
        .await;
    let checking = story
        .holding("checking", "USD", &[("2026-10-20", 50_000)])
        .await;
    let transfer = Some(&story.transfer);
    story.pay(brokerage, "2026-10-10", -100_000, transfer).await;
    story.pay(checking, "2026-10-10", 50_000, transfer).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(
        &answer,
        &[
            ("total", -50_000),
            ("paid_in_unlinked", -100_000),
            ("added_or_closed", 50_000),
        ],
    );
}

/// 1,000 USD left the brokerage and 950 EUR arrived, at parity, with no link.
#[tokio::test]
async fn an_unlinked_withdrawal_into_another_currency_is_not_saved() {
    let story = story().await;
    let days = [(FROM, "1"), ("2026-10-15", "1"), (LAST, "1")];
    story.world.rates("USD", &days).await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 300_000), (LAST, 200_000)])
        .await;
    let savings = story
        .holding("savings", "EUR", &[(FROM, 10_000), (LAST, 105_000)])
        .await;
    let transfer = Some(&story.transfer);
    story.pay(brokerage, "2026-10-15", -100_000, transfer).await;
    story.pay(savings, "2026-10-15", 95_000, transfer).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(
        &answer,
        &[
            ("total", -5_000),
            ("paid_in_unlinked", -100_000),
            ("not_explained", 95_000),
        ],
    );
}

/// An unfiled payment dated after checking closed empty takes nothing off what reached the
/// brokerage.
#[tokio::test]
async fn what_posts_after_a_closing_leaves_a_contribution_alone() {
    let story = story().await;
    let closed_on = "2026-10-10";
    let checking = story
        .holding("checking", "USD", &[(FROM, 0), (closed_on, 0)])
        .await;
    let brokerage = story
        .holding("brokerage", "USD", &[(FROM, 100_000), (LAST, 150_000)])
        .await;
    story.pay(checking, "2026-10-20", -50_000, None).await;
    story
        .pay(brokerage, "2026-10-15", 50_000, Some(&story.transfer))
        .await;
    story.close(checking, closed_on).await;

    let answer = story.change(OCTOBER).await;

    let arrived = [("total", 50_000), ("paid_in_unlinked", 50_000)];
    assert_parts(&answer, &arrived);
    assert_eq!(cautions(&answer), ["posted_after_closing"]);
}

/// A 50 purchase listed twice took 50 off the balance: it is spent once.
#[tokio::test]
async fn a_purchase_that_may_be_listed_twice_is_spent_once() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 100_000), (LAST, 95_000)])
        .await;
    let food = Some(&story.food);
    let first = story.pay(checking, "2026-10-10", -5_000, food).await;
    let again = story.pay(checking, "2026-10-11", -5_000, food).await;
    story.doubted(&again, &first).await;

    let answer = story.change(OCTOBER).await;

    assert_parts(&answer, &[("total", -5_000), ("saved", -5_000)]);
    assert_eq!(reasons(&answer), ["possible_duplicate", "balance_differs"]);
}

/// 1,250 USD left and 960 EUR arrived, at 1.25 throughout: 40 EUR went to a fee, not a rate.
#[tokio::test]
async fn what_an_exchange_kept_is_not_the_rates_doing() {
    for (filed, part) in [(false, "not_explained"), (true, "saved")] {
        let story = story().await;
        let spent = filed.then_some(&story.food);
        let days = [(FROM, "1.25"), ("2026-10-15", "1.25"), (LAST, "1.25")];
        story.world.rates("USD", &days).await;
        let checking = story
            .holding("checking", "USD", &[(FROM, 200_000), (LAST, 75_000)])
            .await;
        let livret = story
            .holding("savings", "EUR", &[(FROM, 10_000), (LAST, 106_000)])
            .await;
        let left = story.pay(checking, "2026-10-15", -125_000, spent).await;
        let arrived = story.pay(livret, "2026-10-15", 96_000, None).await;
        story.link(&left, &arrived).await;

        let answer = story.change(OCTOBER).await;

        assert_parts(&answer, &[("total", -5_000), (part, -5_000)]);
        if !filed {
            assert_eq!(reasons(&answer), ["exchange_sides_differ"]);
        }
    }
}

/// Balances alone say that a mortgage owes less, not that anybody paid it.
#[tokio::test]
async fn balances_alone_explain_no_loan() {
    let story = story().await;
    let mortgage = story
        .holding(
            "mortgage",
            "USD",
            &[(FROM, -20_000_000), (LAST, -15_000_000)],
        )
        .await;
    let home = story
        .holding("property", "USD", &[(FROM, 40_000_000), (LAST, 41_000_000)])
        .await;
    let grants = vec![on(mortgage, Balances), on(home, Balances)];
    let half = story.world.token(Scope::Read, grants).await;

    let (_, text) = story.asked(&half, OCTOBER).await;

    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_parts(
        &answer,
        &[
            ("total", 6_000_000),
            ("revalued", 1_000_000),
            ("not_explained", 5_000_000),
        ],
    );
    assert_eq!(reasons(&answer), ["transactions_not_visible"]);
}

/// Each fits and their sum doesn't: refused as the other reports refuse it.
#[tokio::test]
async fn a_sum_too_large_is_refused() {
    let story = story().await;
    let checking = story
        .holding("checking", "USD", &[(FROM, 0), (LAST, 100)])
        .await;
    for day in ["2026-10-10", "2026-10-11"] {
        let income = Some(&story.income);
        let huge = 5_000_000_000_000_000_000;
        story.pay(checking, day, huge, income).await;
    }

    let (status, _) = story.asked(&story.world.admin, OCTOBER).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

//! The mark "approximate" is a decision of its own: no change of plan takes it back. What it closed
//! is kept with the link that closed it, so that stays paid while the link stands, and a payment
//! that is linked after the mark is taken off pays what it is.

use super::super::marked::Mark;
use super::super::moved::{due, fortnightly, one_off};
use super::*;

const NOV_5: &str = "2026-11-05";

impl Rent {
    /// Whether 6.00 more find something of a bill to pay, as they do of one that 3.00 or 4.00 paid
    /// only in part.
    async fn is_open(&self) -> bool {
        let before = self.links().await.len();
        self.pay("2026-11-12", 600).await;
        self.links().await.len() > before
    }

    /// The bank takes `paid` back, or gives it again.
    async fn withdraw(&self, paid: TransactionId, is_withdrawn: bool) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.set_flag(paid, TransactionFlag::SourceRemoved, is_withdrawn)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// 3.00 pay the 10.00 whole under an agent's name and mark, and a member then says that the
    /// amount isn't approximate.
    async fn paid_before_a_members_no(&self) -> TransactionId {
        let paid = self.pay("2026-11-06", 300).await;
        self.agent_names(&[named("purchase", "confirmed")]).await;
        assert_eq!(self.agent_marks(true).await.0, 200);
        self.member_names("purchase", false).await;
        paid
    }

    /// Payments to another name, from 7 November on.
    async fn pay_landlord(&self, amounts: &[i64]) {
        for (day, amount) in (7..).zip(amounts) {
            let paid = self.pay(&format!("2026-11-{day:02}"), *amount).await;
            self.reads(paid, "Landlord").await;
        }
    }

    /// The links by amount.
    async fn sorted_links(&self) -> Vec<(String, i64, &'static str)> {
        let mut links = self.links().await;
        links.sort_unstable();
        links
    }
}

/// Each change of plan an agent makes for this month.
fn changes() -> [(&'static str, Vec<Value>); 4] {
    let amount = json!({"amount": {"minor_units": 1_200, "currency": "USD"}});
    let next = json!({"amount": {"minor_units": 1_300, "currency": "USD"},
                      "effective_from": "next_month"});
    [
        ("amount", vec![amount]),
        ("next month's amount", vec![next]),
        ("tier", vec![json!({"tier": "flexible"})]),
        (
            "a budget and back",
            vec![json!({"spending": "budget"}), json!({"spending": "bill"})],
        ),
    ]
}

/// 4.00 then pay the bill whole when a member says it is approximate, and in part when they say it
/// isn't.
#[tokio::test]
async fn no_change_of_plan_changes_what_a_member_said_of_the_mark() {
    for is_marked in [true, false] {
        for (what, patches) in changes() {
            let rent = rent().await;
            rent.agent_marks(!is_marked).await;
            rent.member_names("purchase", is_marked).await;

            for patch in &patches {
                rent.change(patch).await;
            }

            let listed = rent.listed_rent().await["approximate"].clone();
            assert_eq!(listed, is_marked, "{what}");
            rent.pay("2026-11-06", 400).await;
            assert_eq!(rent.links().await, one(NOV_5, 400, "name"), "{what}");
            assert_eq!(rent.is_open().await, !is_marked, "{what}");
        }
    }
}

#[tokio::test]
async fn no_change_of_plan_opens_what_was_paid_before_the_mark_was_taken_off() {
    for (what, patches) in changes() {
        let rent = rent().await;
        rent.paid_before_a_members_no().await;

        for patch in &patches {
            rent.change(patch).await;
        }

        assert_eq!(rent.listed_rent().await["approximate"], false, "{what}");
        assert_eq!(rent.links().await, one(NOV_5, 300, "name"), "{what}");
        assert!(!rent.is_open().await, "{what}");
    }
}

/// 3.00 pay 10.00 under an agent's mark, and the member then says that the amount isn't
/// approximate. What was paid stays so. Once the agent takes its name off, the bill is open, and
/// the same 3.00 pay only a part of it.
#[tokio::test]
async fn a_members_no_holds_once_an_agent_opens_the_bill_again() {
    for (what, schedule, on, days_later) in [
        ("this month's", monthly(NOV_5), NOV_5, 0),
        ("an earlier month's", monthly(NOV_5), NOV_5, 31),
        ("a one-off", one_off("2026-11-10"), "2026-11-10", 0),
        ("a past one-off", one_off("2026-11-10"), "2026-11-10", 31),
    ] {
        let rent = due(1_000, &schedule).await;
        rent.pay("2026-11-11", 300).await;
        rent.agent_names(&[named("purchase", "confirmed")]).await;
        assert_eq!(rent.agent_marks(true).await.0, 200, "{what}");
        let clock = &rent.world.server.clock;
        clock.advance(jiff::SignedDuration::from_hours(24 * days_later));
        rent.member_names("purchase", false).await;
        assert_eq!(rent.links().await, one(on, 300, "name"), "{what}");

        let opened = json!([{"item": rent.item, "due_on": on}]);
        assert_eq!(rent.agent_names(&[]).await["opens"], opened, "{what}");
        rent.agent_names(&[named("purchase", "confirmed")]).await;

        assert_eq!(rent.links().await, one(on, 300, "name"), "{what}");
        let saved = rent.agent_names(&[]).await;
        assert_eq!(saved["opens"], json!([]), "{what}: it wasn't paid");
    }
}

/// The agent's name goes for another, which fits other payments: less than a quarter of the bill, or
/// two. Each pays what it is, since the mark was off when it was linked.
#[tokio::test]
async fn what_replaces_a_payment_is_judged_without_the_mark_taken_off() {
    for amounts in [&[200][..], &[400, 500]] {
        let rent = rent().await;
        rent.paid_before_a_members_no().await;
        rent.pay_landlord(amounts).await;

        let saved = rent.agent_names(&[named("landlord", "confirmed")]).await;

        let paid = amounts.iter();
        let paid = paid.map(|amount| (NOV_5.to_owned(), *amount, "name"));
        let paid: Vec<_> = paid.collect();
        assert_eq!(rent.sorted_links().await, paid, "{amounts:?}");
        let opened = json!([{"item": rent.item, "due_on": NOV_5}]);
        assert_eq!(saved["opens"], opened, "{amounts:?}");
    }
}

/// The other name fits the same payment, whose link stands: the bill stays paid, and takes none of
/// the other payments with that name.
#[tokio::test]
async fn a_link_that_another_name_keeps_still_closes_its_bill() {
    let rent = rent().await;
    let paid = rent.paid_before_a_members_no().await;
    rent.reads(paid, "Purchase Landlord").await;
    rent.pay_landlord(&[700]).await;

    let saved = rent.agent_names(&[named("landlord", "confirmed")]).await;

    assert_eq!(saved["opens"], json!([]));
    assert_eq!(rent.links().await, one(NOV_5, 300, "name"));
}

/// An agent opens November, 10.00 pay it, and the member marks the rent again. Once the bank takes
/// the 10.00 back, the 3.00 of before pay it as the last word says: whole, or a part once the member
/// took that back too.
#[tokio::test]
async fn an_opened_bill_follows_the_last_word_and_no_earlier_one() {
    for is_marked in [true, false] {
        let rent = rent().await;
        rent.paid_before_a_members_no().await;
        rent.agent_names(&[]).await;
        let whole = rent.pay("2026-11-08", 1_000).await;
        assert_eq!(rent.links().await, one(NOV_5, 1_000, "exact"));
        rent.member_names("", true).await;
        if !is_marked {
            rent.member_names("", false).await;
        }
        rent.agent_names(&[named("purchase", "confirmed")]).await;

        rent.withdraw(whole, true).await;

        assert_eq!(rent.links().await, one(NOV_5, 300, "name"));
        assert_eq!(rent.is_open().await, !is_marked, "marked {is_marked}");
    }
}

/// The mark is taken off while the bank has the payment back. While the rent is paused its link
/// stands all along, so it stays as it was made. Otherwise the link goes, and the one made when the
/// payment is given again pays a part.
#[tokio::test]
async fn a_payment_given_again_pays_as_its_link_says() {
    for is_paused in [true, false] {
        let rent = rent().await;
        let paid = rent.pay("2026-11-06", 300).await;
        rent.agent_names(&[named("purchase", "confirmed")]).await;
        assert_eq!(rent.agent_marks(true).await.0, 200);
        if is_paused {
            rent.change(&json!({"active": false})).await;
        }
        rent.withdraw(paid, true).await;
        assert_eq!(rent.links().await.len(), usize::from(is_paused));
        rent.member_names("purchase", false).await;

        rent.withdraw(paid, false).await;
        if is_paused {
            rent.change(&json!({"active": true})).await;
        }

        assert_eq!(rent.links().await, one(NOV_5, 300, "name"));
        assert_eq!(rent.is_open().await, !is_paused, "paused {is_paused}");
    }
}

/// A link by hand to a payment that the bank took back stays and counts for nothing. The payments
/// that come instead pay what they are.
#[tokio::test]
async fn a_withdrawn_payment_somebody_linked_closes_nothing_for_another() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 300).await;
    rent.agent_marks(true).await;
    rent.link_by_hand(paid, date(2026, 11, 5), 300).await;
    rent.member_names("purchase", false).await;
    assert!(!rent.is_open().await, "the link was made under the mark");

    rent.withdraw(paid, true).await;

    let paid = [(300, "member"), (600, "name")];
    let paid = paid.map(|(amount, basis)| (NOV_5.to_owned(), amount, basis));
    assert_eq!(rent.sorted_links().await, paid);
    rent.pay("2026-11-13", 400).await;
    assert_eq!(rent.links().await.len(), 3, "6.00 paid it only in part");
}

/// A link by hand to a payment that the bank took back pays nothing, so a mark that comes and goes
/// meanwhile closes nothing with it. If the payment counted at any time while the mark stood, it paid
/// the bill whole, and does so again.
#[tokio::test]
async fn a_mark_closes_a_bill_only_with_a_payment_that_counted_under_it() {
    for (what, is_given_back, is_taken_again) in [
        ("withdrawn all along", false, false),
        ("given back under the mark", true, false),
        ("and withdrawn again", true, true),
    ] {
        let rent = rent().await;
        let paid = rent.pay("2026-11-06", 300).await;
        rent.member_names("purchase", false).await;
        rent.link_by_hand(paid, date(2026, 11, 5), 300).await;
        rent.withdraw(paid, true).await;
        let (_, saved) = rent.agent_marks(true).await;
        assert_eq!(saved["closes"], json!([]), "{what}");
        if is_given_back {
            rent.withdraw(paid, false).await;
        }
        if is_taken_again {
            rent.withdraw(paid, true).await;
        }

        let (status, saved) = rent.agent_marks(false).await;

        assert_eq!(status, 200, "{what}");
        assert_eq!(saved["opens"], json!([]), "{what}");
        rent.withdraw(paid, false).await;
        assert_eq!(rent.links().await, one(NOV_5, 300, "member"), "{what}");
        assert_eq!(rent.is_open().await, !is_given_back, "{what}");
    }
}

/// 3.00 of the 10.00 count for nothing for now, so the mark closes nothing with them: the bill still
/// holds all that 2.00 beside them, if there are any, leave of it. Once the 3.00 count again, they
/// pay it whole as any payment under the mark does.
async fn a_mark_says_what_it_closes_beside(what: WhyNot) {
    for has_other in [false, true] {
        let rent = rent().await;
        let savings = rent.world.funded("Savings", 1_000).await;
        let paid = rent.pay("2026-11-06", 300).await;
        rent.agent_names(&[named("purchase", "confirmed")]).await;
        if has_other {
            rent.pay("2026-11-07", 200).await;
        }
        let said = match what {
            WhyNot::Duplicate => {
                rent.mark_duplicate(paid, true).await;
                Some(Mark::Duplicate)
            }
            WhyNot::Transfer => Some(rent.mark_transfer(paid, savings, 300).await),
            WhyNot::Withdrawn => {
                rent.withdraw(paid, true).await;
                None
            }
        };

        let (status, saved) = rent.agent_marks(true).await;

        assert_eq!(status, 200);
        let frees = json!({"minor_units": 800, "currency": "USD"});
        let closed = json!([{"item": rent.item, "due_on": NOV_5, "frees": frees}]);
        let closed = if has_other { closed } else { json!([]) };
        assert_eq!(saved["closes"], closed, "another: {has_other}");
        match said {
            Some(said) => rent.clear(paid, said).await,
            None => rent.withdraw(paid, false).await,
        }
        rent.agent_marks(false).await;
        assert!(!rent.is_open().await, "another: {has_other}");
    }
}

/// Why a payment counts for nothing for now.
#[derive(Clone, Copy)]
enum WhyNot {
    Duplicate,
    Transfer,
    Withdrawn,
}

#[tokio::test]
async fn a_mark_closes_nothing_with_what_may_be_a_duplicate() {
    a_mark_says_what_it_closes_beside(WhyNot::Duplicate).await;
}

#[tokio::test]
async fn a_mark_closes_nothing_with_a_transfer() {
    a_mark_says_what_it_closes_beside(WhyNot::Transfer).await;
}

#[tokio::test]
async fn a_mark_closes_nothing_with_a_withdrawn_payment() {
    a_mark_says_what_it_closes_beside(WhyNot::Withdrawn).await;
}

/// A member linked the payment under the mark, which is taken off since. The record that is kept
/// instead is of another amount, so it pays only that.
#[tokio::test]
async fn a_merge_into_another_amount_hands_on_a_persons_link_without_the_closing() {
    for (kept_amount, is_open) in [(300, false), (290, true)] {
        let rent = rent().await;
        let gone = rent.pay("2026-11-06", 300).await;
        rent.member_names("purchase", true).await;
        rent.link_by_hand(gone, date(2026, 11, 5), 300).await;
        rent.member_names("purchase", false).await;
        let kept = rent.pay("2026-11-07", kept_amount).await;

        let ledger = rent.world.server.app_state().ledger;
        let merged = ledger.merge(&rent.world.alice, kept, gone, true).await;
        merged.unwrap();

        assert_eq!(rent.links().await, one(NOV_5, kept_amount, "member"));
        assert_eq!(rent.is_open().await, is_open, "{kept_amount}");
    }
}

/// The mark still stands when the payment a member linked is merged into one of less, which then pays
/// the bill whole as any payment linked now does, and still does once the mark is taken off.
#[tokio::test]
async fn a_merge_into_less_under_the_mark_closes_the_bill_for_good() {
    let rent = rent().await;
    let gone = rent.pay("2026-11-06", 300).await;
    rent.member_names("purchase", true).await;
    rent.link_by_hand(gone, date(2026, 11, 5), 300).await;
    let kept = rent.pay("2026-11-07", 290).await;

    let ledger = rent.world.server.app_state().ledger;
    let merged = ledger.merge(&rent.world.alice, kept, gone, true).await;
    merged.unwrap();
    assert!(rent.stored().await.payments[0].closes);
    rent.member_names("purchase", false).await;

    assert_eq!(rent.links().await, one(NOV_5, 290, "member"));
    assert!(!rent.is_open().await);
}

/// The payment turns out to be another record of one that is kept. Of the same amount, that one pays
/// the bill whole too. Of another, it is matched as any payment is now.
#[tokio::test]
async fn a_merge_hands_the_closing_on_with_the_link() {
    for (kept_amount, is_open) in [(300, false), (290, true)] {
        let rent = rent().await;
        let gone = rent.paid_before_a_members_no().await;
        let kept = rent.pay("2026-11-07", kept_amount).await;
        assert_eq!(rent.links().await.len(), 1);

        let ledger = rent.world.server.app_state().ledger;
        let merged = ledger.merge(&rent.world.alice, kept, gone, true).await;
        merged.unwrap();

        assert_eq!(rent.links().await, one(NOV_5, kept_amount, "name"));
        assert_eq!(rent.is_open().await, is_open, "{kept_amount}");
    }
}

/// 8.50 pay the 10.00 of the 15th under the mark. The mark is taken off while the plan has no such
/// date, or before the bill's day moves: it is paid on whatever day it is due.
#[tokio::test]
async fn a_bill_paid_under_the_mark_stays_paid_when_its_date_goes_or_moves() {
    let ended = json!({"type": "recurring", "every": 2, "unit": "weeks",
                       "anchor_on": "2026-11-01", "end_on": "2026-11-10"});
    for (what, first, before, after, on) in [
        (
            "gone and back",
            fortnightly(),
            Some(ended),
            fortnightly(),
            "2026-11-15",
        ),
        (
            "moved",
            monthly("2026-11-15"),
            None,
            monthly("2026-11-20"),
            "2026-11-20",
        ),
    ] {
        let rent = due(1_000, &first).await;
        if before.is_some() {
            // The bill of the 1st, so that the other payment is the 15th's.
            rent.pay("2026-11-02", 1_000).await;
        }
        rent.pay("2026-11-14", 850).await;
        rent.agent_names(&[named("purchase", "confirmed")]).await;
        rent.agent_marks(true).await;
        let paid_on = |on: &str| (on.to_owned(), 850, "name");
        let is_paid = rent.links().await.contains(&paid_on("2026-11-15"));
        assert!(is_paid, "{what}");
        if let Some(schedule) = before {
            rent.change(&json!({"schedule": schedule})).await;
        }
        assert_eq!(rent.agent_marks(false).await.0, 200, "{what}");
        rent.change(&json!({"schedule": after})).await;
        assert!(rent.links().await.contains(&paid_on(on)), "{what}");

        let saved = rent.agent_names(&[]).await;

        let opened = json!([{"item": rent.item, "due_on": on}]);
        assert_eq!(saved["opens"], opened, "{what}: it was paid until now");
    }
}

/// A one-off of 10.00 is paid with 8.50 because it is approximate. Later a mark finds nothing left
/// to close, whether the first was taken off or its day moved.
#[tokio::test]
async fn a_one_off_paid_under_the_mark_stays_paid() {
    for (what, is_unmarked, moved_to) in [
        ("the mark is taken off", true, None),
        ("its day moves on", false, Some("2026-12-20")),
        ("its day moves back", false, Some("2026-10-20")),
        ("both", true, Some("2026-12-20")),
    ] {
        let mut rent = rent().await;
        let one_off = json!({"type": "one_off", "on": "2026-11-10"});
        let body = outflow("Boiler", 1_000, rent.category, &one_off);
        rent.item = rent.world.item(&body).await;
        let paid = rent.pay("2026-11-11", 850).await;
        rent.link_by_hand(paid, date(2026, 11, 10), 850).await;
        let (_, saved) = rent.agent_marks(true).await;
        assert_eq!(saved["closes"].as_array().unwrap().len(), 1, "{what}");
        if is_unmarked {
            let (status, saved) = rent.agent_marks(false).await;
            assert_eq!(status, 200, "{what}");
            assert_eq!(saved["opens"], json!([]), "{what}");
            assert_eq!(rent.listed_rent().await["approximate"], false, "{what}");
        }
        if let Some(on) = moved_to {
            rent.change(&json!({"schedule": {"type": "one_off", "on": on}}))
                .await;
        }
        let clock = &rent.world.server.clock;
        clock.advance(jiff::SignedDuration::from_hours(24 * 31));

        // Whether it still counts as marked: a mark would close it again, and say so.
        rent.agent_marks(false).await;
        let (_, saved) = rent.agent_marks(true).await;
        assert_eq!(saved["closes"], json!([]), "{what}");
    }
}

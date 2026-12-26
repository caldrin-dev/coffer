//! One name replaced by another in one request. A payment that the new name fits too stays with its
//! bill, which stays paid, whatever its other payments and bills are by then. One that it doesn't
//! fit leaves its bill, and only that one.

use super::super::moved::due;
use super::*;

const NOV_1: &str = "2026-11-01";
const DEC_1: &str = "2026-12-01";
const JAN_1: &str = "2027-01-01";

const COMPANY: &str = "Electric Company";
const POWER: &str = "Electric Power";

fn linked(paid: &[(&str, i64)]) -> Vec<(String, i64, &'static str)> {
    let paid = paid.iter();
    paid.map(|&(on, minor)| (on.to_owned(), minor, "name"))
        .collect()
}

/// A confirmed name whose biller also sells other things.
fn also_sells(words: &str) -> Value {
    json!({"words": words, "sells_more": true, "state": "confirmed"})
}

impl Rent {
    /// 100.00 of electricity on the 1st of each month, approximate and named "Electric", with a
    /// payment on each of the days of `paid`: what it is, and what the bank writes.
    async fn electricity(paid: &[(&str, i64, &str)]) -> Self {
        let rent = due(10_000, &monthly(NOV_1)).await;
        let clock = &rent.world.server.clock;
        clock.advance(jiff::SignedDuration::from_hours(24 * 60));
        for (on, minor, text) in paid {
            let paid = rent.pay(on, *minor).await;
            rent.reads(paid, text).await;
        }
        assert_eq!(rent.agent_marks(true).await.0, 200);
        rent.agent_names(&[named("electric", "confirmed")]).await;
        rent
    }

    /// The links, by date.
    async fn by_date(&self) -> Vec<(String, i64, &'static str)> {
        let mut links = self.links().await;
        links.sort_unstable();
        links
    }

    /// The days of the bills that are open once `words` replace the name, in the same request as
    /// the mark is taken off if `unmarks`.
    async fn replace(&self, words: &str, unmarks: bool) -> Vec<Value> {
        let mut operation = self.operation(&[named(words, "confirmed")]).await;
        if unmarks {
            operation["approximate"] = json!(false);
        }
        let (status, saved) = self.send(operation).await;
        assert_eq!(status, 200);
        let opens = saved["opens"].as_array().unwrap().iter();
        opens.map(|one| one["due_on"].clone()).collect()
    }

    /// November's bill, paid whole by 30.00 under a mark that is taken off since. The bank wrote
    /// `other` of them, and `shown` in a second record that is kept instead.
    async fn paid_by_two_records(shown: &str, other: &str) -> Self {
        let rent = Self::electricity(&[(NOV_1, 3_000, other)]).await;
        assert_eq!(rent.agent_marks(false).await.0, 200);
        let gone = rent.stored().await.payments[0].transaction;
        let kept = rent.pay("2026-11-02", 3_000).await;
        rent.reads(kept, shown).await;
        for one in [gone, kept] {
            rent.keeps_record(one).await;
        }
        let ledger = rent.world.server.app_state().ledger;
        let merged = ledger.merge(&rent.world.alice, kept, gone, true).await;
        merged.unwrap();
        assert_eq!(rent.by_date().await, linked(&[(NOV_1, 3_000)]));
        assert!(rent.all_close().await);
        rent
    }

    /// A member gives the bill these names instead of those it has. One that stays as it was
    /// stays whose it was.
    async fn member_replaces(&self, names: &[Value]) {
        let operation = self.operation(names).await;
        let operation = serde_json::from_value(operation).unwrap();
        let sessions = &self.world.server.sessions;
        let secret = sessions.create(self.world.alice.member).await.unwrap();
        let actor = sessions.resolve(secret.expose_secret()).await.unwrap();
        let ledger = &self.world.server.ledger;
        let saved = ledger.set_bill_names(&actor, vec![operation]).await;
        saved.unwrap();
    }

    /// Whether each link pays its bill whole.
    async fn all_close(&self) -> bool {
        self.stored().await.payments.iter().all(|one| one.closes)
    }
}

/// December's 70.00 are just what November's 30.00 leave of 100.00.
#[tokio::test]
async fn bills_paid_under_the_mark_stay_paid_under_another_name_that_fits() {
    for (what, paid) in [
        ("two months", &[(NOV_1, 3_000), (DEC_1, 7_000)][..]),
        (
            "three months",
            &[(NOV_1, 3_000), (DEC_1, 7_000), (JAN_1, 4_000)],
        ),
        // Less than a quarter pays no approximate bill by itself, but a mark set later closes it.
        ("a small part", &[(NOV_1, 1_000), (DEC_1, 9_000)]),
    ] {
        for is_same_request in [true, false] {
            let payments = paid.iter().map(|&(on, minor)| (on, minor, COMPANY));
            let rent = Rent::electricity(&[]).await;
            assert_eq!(rent.agent_marks(false).await.0, 200);
            for (on, minor, text) in payments {
                let payment = rent.pay(on, minor).await;
                rent.reads(payment, text).await;
                // Each month is paid before the next, so none pays what another left.
                rent.agent_marks(true).await;
                rent.agent_marks(false).await;
            }
            assert_eq!(rent.by_date().await, linked(paid), "{what}");
            assert_eq!(rent.agent_marks(true).await.0, 200);
            if !is_same_request {
                rent.agent_marks(false).await;
            }

            let opened = rent.replace(COMPANY, is_same_request).await;

            let case = format!("{what}, in the same request: {is_same_request}");
            assert!(opened.is_empty(), "{case}");
            assert_eq!(rent.by_date().await, linked(paid), "{case}");
            assert!(rent.all_close().await, "{case}");
        }
    }
}

/// The bill of a month is paid on its day, and then due on the 28th: too long after its payment for
/// coffer to link the two now.
#[tokio::test]
async fn a_paid_bill_whose_day_moved_stays_paid_under_another_name_that_fits() {
    let rent = Rent::electricity(&[(NOV_1, 3_000, COMPANY)]).await;
    // Back to November, which only a change made in it or before moves.
    let clock = &rent.world.server.clock;
    clock.advance(jiff::SignedDuration::from_hours(-24 * 50));
    rent.change(&json!({"schedule": monthly("2026-11-28")}))
        .await;
    let paid = linked(&[("2026-11-28", 3_000)]);
    assert_eq!(rent.by_date().await, paid);

    let opened = rent.replace(COMPANY, true).await;

    assert_eq!(opened, [] as [Value; 0]);
    assert_eq!(rent.by_date().await, paid);
    assert!(rent.all_close().await);
}

/// The new name fits November's payment and not December's. Only December opens.
#[tokio::test]
async fn only_a_payment_the_new_name_does_not_fit_leaves_its_bill() {
    let paid = [(NOV_1, 3_000, COMPANY), (DEC_1, 7_000, POWER)];
    let rent = Rent::electricity(&paid).await;
    assert_eq!(rent.by_date().await.len(), 2);

    let opened = rent.replace(COMPANY, true).await;

    assert_eq!(opened, [json!(DEC_1)]);
    assert_eq!(rent.by_date().await, linked(&[(NOV_1, 3_000)]));
    assert!(rent.all_close().await);
}

/// Two records of one payment are merged, and the one kept shows a text that has no name of the
/// bill. The other's record came with the link, and still says whose the payment is. A name that
/// fits neither text opens the bill.
#[tokio::test]
async fn a_bill_paid_by_two_merged_records_stays_paid_under_another_name_that_fits_either() {
    let rent = Rent::electricity(&[]).await;
    let gone = rent.pay(NOV_1, 3_000).await;
    rent.reads(gone, COMPANY).await;
    let kept = rent.pay("2026-11-02", 3_000).await;
    rent.reads(kept, "Grocer").await;
    for one in [gone, kept] {
        rent.keeps_record(one).await;
    }
    let paid = linked(&[(NOV_1, 3_000)]);
    assert_eq!(rent.by_date().await, paid);
    let ledger = rent.world.server.app_state().ledger;
    let merged = ledger.merge(&rent.world.alice, kept, gone, true).await;
    merged.unwrap();
    assert_eq!(rent.by_date().await, paid);

    let opened = rent.replace("company", true).await;

    assert_eq!(opened, [] as [Value; 0]);
    assert_eq!(rent.by_date().await, paid);
    assert!(rent.all_close().await);
    let link = rent.stored().await.payments[0].link();
    assert_eq!(link.transaction, kept);
    let mut tx = rent.world.server.store.begin_read().await.unwrap();
    let name = tx.name_behind_link(&link).await.unwrap();
    assert_eq!(name.as_deref(), Some("company"), "what it rests on now");
    drop(tx);

    assert_eq!(rent.replace("power", false).await, [json!(NOV_1)]);
    assert_eq!(rent.by_date().await, []);
}

/// 30.00 paid the bill of 100.00 whole, and a second record of them was merged since. Two names fit,
/// each one record: a member's, whose biller also sells other things, and an agent's that says no
/// such thing. The member's decides, whichever record is shown, and 30.00 aren't about 100.00.
#[tokio::test]
async fn an_agents_name_on_another_record_doesnt_outweigh_a_members_that_also_sells() {
    for (what, shown, other) in [
        ("the member's is shown", COMPANY, POWER),
        ("the agent's is shown", POWER, COMPANY),
    ] {
        let rent = Rent::paid_by_two_records(shown, other).await;
        let members = [named("electric", "confirmed"), also_sells("company")];
        rent.member_replaces(&members).await;
        assert_eq!(rent.by_date().await.len(), 1, "{what}: it rests on another");

        let agents = [also_sells("company"), named("power", "confirmed")];
        let saved = rent.agent_names(&agents).await;

        let opened = json!([{"item": rent.item, "due_on": NOV_1}]);
        assert_eq!(saved["opens"], opened, "{what}");
        assert_eq!(rent.by_date().await, [], "{what}");
    }
}

/// Both names are a member's, and only the one that doesn't also sell other things keeps 30.00 as
/// the payment of 100.00. The link rests on that one, whichever record is shown, so it goes with it.
#[tokio::test]
async fn a_link_kept_by_the_name_on_another_record_goes_with_that_name() {
    for (what, shown, other) in [
        ("the one that also sells is shown", COMPANY, POWER),
        ("the other is shown", POWER, COMPANY),
    ] {
        let rent = Rent::paid_by_two_records(shown, other).await;
        let both = [also_sells("company"), named("power", "confirmed")];
        rent.member_replaces(&both).await;
        assert_eq!(rent.by_date().await, linked(&[(NOV_1, 3_000)]), "{what}");
        let link = rent.stored().await.payments[0].link();
        let mut tx = rent.world.server.store.begin_read().await.unwrap();
        let name = tx.name_behind_link(&link).await.unwrap();
        assert_eq!(name.as_deref(), Some("power"), "{what}");
        drop(tx);

        rent.member_replaces(&[also_sells("company")]).await;

        assert_eq!(rent.by_date().await, [], "{what}");
    }
}

/// A member linked 70.00 to the bill, and 30.00 that the name fits paid the rest. The bank then says
/// that the 70.00 were another amount, or somebody that they are a transfer, before the name is
/// replaced by one whose biller also sells other things. The 30.00 stay only while they are about
/// what the other payment leaves of the bill now, and are back once it counts again.
#[tokio::test]
async fn a_payment_is_weighed_against_what_the_others_pay_now() {
    for (what, now, stays) in [
        ("as it was", Some(7_000), true),
        ("a little less", Some(6_800), true),
        ("much less", Some(1_000), false),
        ("a transfer", None, false),
    ] {
        let rent = Rent::electricity(&[(NOV_1, 3_000, COMPANY)]).await;
        assert_eq!(rent.agent_marks(false).await.0, 200);
        let payment = rent.pays_at_a_bank("2026-11-03", 7_000, "Grocer").await;
        let part = payment.paid;
        rent.link_by_hand(part, date(2026, 11, 1), 7_000).await;
        let savings = rent.world.funded("Savings", 1_000).await;
        let mark = match now {
            Some(minor) => {
                rent.bank_corrects(&payment, minor).await;
                None
            }
            None => Some(rent.mark_transfer(part, savings, 7_000).await),
        };

        let saved = rent.agent_names(&[also_sells(COMPANY)]).await;

        let opened = json!([{"item": rent.item, "due_on": NOV_1}]);
        let opened = if stays { json!([]) } else { opened };
        assert_eq!(saved["opens"], opened, "{what}");
        let expected = if stays { 2 } else { 1 };
        assert_eq!(rent.links().await.len(), expected, "{what}");
        if let Some(mark) = mark {
            rent.clear(part, mark).await;
            assert_eq!(rent.links().await.len(), 2, "{what}, and it counts again");
        }
    }
}

/// Another bill's name fits the payments too. New ones would be linked to neither, but nobody said
/// that these are the other's.
#[tokio::test]
async fn payments_that_two_bills_names_fit_stay_with_the_one_they_paid() {
    let paid = [(NOV_1, 3_000, COMPANY), (DEC_1, 7_000, COMPANY)];
    let rent = Rent::electricity(&paid).await;
    let water = outflow("Water", 5_000, rent.category, &monthly(NOV_1));
    let water = id(&rent.world.item(&water).await);
    let mut tx = rent.world.server.store.begin().await.unwrap();
    let name = BillName::new("company", false).unwrap();
    tx.put_bill_name(&BillNameRecord {
        item: water,
        name,
        ..rent.name()
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let opened = rent.replace(COMPANY, true).await;

    assert_eq!(opened, [] as [Value; 0]);
    let both = linked(&[(NOV_1, 3_000), (DEC_1, 7_000)]);
    assert_eq!(rent.by_date().await, both);
}

/// 70.00 and 30.00 paid a bill of 100.00, and a mark that came and went closed it with each. Under a
/// name whose biller also sells other things neither is the bill's by itself, and neither says so of
/// the other. What a member linked does.
#[tokio::test]
async fn parts_of_a_bill_dont_vouch_for_each_other_under_a_name_that_also_sells() {
    for (what, paid, by_hand, stays) in [
        ("both fit", [(7_000, COMPANY), (3_000, COMPANY)], false, 0),
        (
            "the other way round",
            [(3_000, COMPANY), (7_000, COMPANY)],
            false,
            0,
        ),
        (
            "one doesn't fit",
            [(7_000, POWER), (3_000, COMPANY)],
            false,
            0,
        ),
        (
            "a member's part",
            [(7_000, "Grocer"), (3_000, COMPANY)],
            true,
            2,
        ),
    ] {
        let rent = Rent::electricity(&[]).await;
        assert_eq!(rent.agent_marks(false).await.0, 200);
        for (on, (minor, text)) in [NOV_1, "2026-11-03"].into_iter().zip(paid) {
            let part = rent.pay(on, minor).await;
            rent.reads(part, text).await;
            if by_hand && minor == 7_000 {
                rent.link_by_hand(part, date(2026, 11, 1), minor).await;
            }
        }
        assert_eq!(rent.agent_marks(true).await.0, 200);
        assert_eq!(rent.agent_marks(false).await.0, 200);
        assert_eq!(rent.links().await.len(), 2, "{what}");
        assert!(rent.all_close().await, "{what}");
        let mut name = named(COMPANY, "confirmed");
        name["sells_more"] = json!(true);

        let saved = rent.agent_names(&[name]).await;

        let opened = json!([{"item": rent.item, "due_on": NOV_1}]);
        let opened = if stays == 0 { opened } else { json!([]) };
        assert_eq!(saved["opens"], opened, "{what}");
        assert_eq!(rent.links().await.len(), stays, "{what}");
    }
}

/// The biller also sells other things under the new name, so 30.00 of 100.00 may be anything, and
/// 95.00 are the bill's.
#[tokio::test]
async fn a_name_that_also_sells_keeps_only_what_is_about_the_amount() {
    let paid = [(NOV_1, 3_000, COMPANY), (DEC_1, 9_500, COMPANY)];
    let rent = Rent::electricity(&paid).await;
    let mut name = named(COMPANY, "confirmed");
    name["sells_more"] = json!(true);

    let saved = rent.agent_names(&[name]).await;

    let opened = json!([{"item": rent.item, "due_on": NOV_1}]);
    assert_eq!(saved["opens"], opened);
    assert_eq!(rent.by_date().await, linked(&[(DEC_1, 9_500)]));
}

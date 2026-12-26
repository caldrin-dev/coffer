//! Each write of an agent that leaves a bill owed for less is one line, held against how the bill
//! really stood before it, and stays until something ends it for good. The rent of 1,000 is due on 5
//! November, and today is 15 November.

use super::*;

/// Alice said that the rent is paid where coffer can't see. The agent says that November's is still
/// owed, and takes that back.
#[tokio::test]
async fn still_owed_taken_back_under_a_members_paid_outside_is_listed() {
    let rent = rent().await;
    rent.alice_tells(outside("2026-11-01")).await;
    rent.a_second_goes_by();
    let owed = rent.agent_tells(answer(NOVEMBER, "still_owed")).await;
    assert_eq!(owed.0, 200);
    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 1_000]));
    rent.a_second_goes_by();

    assert_eq!(rent.agent_undoes(NOVEMBER).await.0, 200);

    assert_eq!(rent.lowered().await, november(1_000, 0));
}

/// 600 were paid from an account that doesn't count any more, and the agent's "paid outside" is
/// older than 30 days. Filing the payment elsewhere takes nothing off the bill.
#[tokio::test]
async fn a_payment_that_counted_for_nothing_takes_nothing_off() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 600).await;
    assert_eq!(rent.agent_tells(paid_by(NOVEMBER, paid)).await.0, 200);
    rent.a_second_goes_by();
    assert_eq!(rent.agent_tells(outside(NOVEMBER)).await.0, 200);
    let ledger = rent.world.server.app_state().ledger;
    let left_out = serde_json::from_value(json!({"include_in_forecast": false})).unwrap();
    let changed = ledger.update_account(&rent.world.alice, rent.checking, left_out);
    changed.await.unwrap();
    rent.days_go_by(31);
    assert_eq!(rent.lowered().await, []);

    let clothes = rent.world.expense("Clothes").await;
    let filed = json!({"splits": [{"category": clothes, "minor_units": -600}]});
    let uri = format!("/api/v1/transactions/{paid}");
    let (world, admin) = (&rent.world, &rent.world.admin);
    let sent = world.send(Method::PATCH, &uri, admin, Some(&filed)).await;
    assert_eq!(sent.0, 200);

    assert_eq!(rent.lowered().await, []);
}

/// One payment of 1,000 pays 600 of the rent and 400 of the storage, and its bank corrects it to 600,
/// which one bill takes whole. The agent deletes the other.
#[tokio::test]
async fn a_payment_that_two_bills_share_hides_nothing() {
    let rent = due(600, &monthly(NOVEMBER)).await;
    let (world, admin) = (&rent.world, &rent.world.admin);
    let storage = outflow("Storage", 400, rent.category, &monthly(NOVEMBER));
    let storage = world.item(&storage).await;
    let storage = storage.as_str().unwrap();
    let payment = rent.pays_at_a_bank("2026-11-06", 1_000, "Purchase").await;
    let paid = payment.paid;
    let mut body = paid_by(NOVEMBER, paid);
    body["paid_by"][0]["minor_units"] = json!(600);
    assert_eq!(rent.agent_tells(body).await.0, 200);
    let mut body = paid_by(NOVEMBER, paid);
    let page = read(&rent, &format!("/api/v1/bills?item={storage}")).await;
    body["revision"] = page["plan_items"][0]["revision"].clone();
    let uri = format!("/api/v1/plan-items/{storage}/bills");
    let sent = world.send(Method::PUT, &uri, admin, Some(&body)).await;
    assert_eq!(sent.0, 200, "{}", sent.1);
    rent.bank_corrects(&payment, 600).await;
    rent.a_second_goes_by();

    let page = read(&rent, "/api/v1/bills").await;
    let mut bills = page["items"].as_array().unwrap().iter();
    let unpaid = bills.find(|one| one["due_on"] == NOVEMBER && one["paid"]["minor_units"] == 0);
    let unpaid = unpaid.expect("one of the two gets nothing");
    let uri = format!("/api/v1/plan-items/{}", unpaid["item"].as_str().unwrap());
    let sent = world.send(Method::DELETE, &uri, admin, None).await;
    assert!(sent.0.is_success());

    let page = read(&rent, "/api/v1/bills").await;
    let listed = page["lowered_by_agents"]["shown"].as_array().unwrap();
    let listed: Vec<_> = listed
        .iter()
        .map(|one| json!([one["item"], one["before"], one["after"]["minor_units"]]))
        .collect();
    let gone = json!([unpaid["item"], unpaid["amount"], 0]);
    assert_eq!(listed, [gone]);
}

/// 700 are planned, the 700 are skipped, and the item becomes a budget. The 300 and the 700 have a line
/// each, whatever the list of what agents closed says.
#[tokio::test]
async fn a_cut_stays_listed_beside_an_answer_whose_bill_is_gone() {
    let rent = rent().await;
    rent.agent_plans(700).await;
    rent.a_second_goes_by();
    let skipped = rent.agent_tells(answer(NOVEMBER, "skipped")).await;
    assert_eq!(skipped.0, 200);
    let both = [november(700, 0), november(1_000, 700)].concat();
    assert_eq!(rent.lowered().await, both);
    rent.a_second_goes_by();

    rent.agent_patches(json!({"spending": "budget"})).await;

    assert_eq!(rent.lowered().await, both);
}

/// What a member said ends an entry for good, though it is taken back, though the item goes, and
/// though both happen within one millisecond.
#[tokio::test]
async fn a_members_word_ends_an_entry_for_good() {
    for case in ["owed, taken back", "owed, deleted", "linked, unlinked"] {
        let rent = rent().await;
        let alice = &rent.world.alice;
        let part = rent.pay("2026-11-06", 100).await;
        rent.agent_plans(700).await;
        assert_eq!(rent.lowered().await, november(1_000, 700), "{case}");

        let word = if case.starts_with("owed") {
            answer(NOVEMBER, "still_owed")
        } else {
            paid_by(NOVEMBER, part)
        };
        rent.alice_tells(word).await;
        assert_eq!(rent.lowered().await, [], "{case}");
        if case.ends_with("deleted") {
            let ledger = rent.world.server.app_state().ledger;
            let deleted = ledger.delete_planned_item(alice, id(&rent.item)).await;
            deleted.unwrap();
        } else {
            rent.takes_back(alice, NOVEMBER).await.unwrap();
        }

        assert_eq!(rent.lowered().await, [], "{case}");
    }
}

/// Alice skipped November, of which 500 were paid. The agent pauses the rent, so that nothing judges
/// its links, and says that the 500 paid something else. What Alice says of December since is no word
/// on that.
#[tokio::test]
async fn an_agents_refusal_stays_listed_whatever_a_member_says_of_another_bill() {
    let rent = rent().await;
    rent.confirm_name().await;
    let part = rent.pay("2026-11-06", 500).await;
    alice_skips(&rent, "2026-11").await;
    rent.agent_patches(json!({"active": false})).await;
    rent.a_second_goes_by();
    let refused = json!({"not_paid_by": [part]});
    assert_eq!(rent.agent_tells(refused).await.0, 200);
    assert_eq!(rent.lowered().await, november(500, 0));

    rent.a_second_goes_by();
    rent.change(&plans(900, "next_month")).await;

    assert_eq!(rent.lowered().await, november(500, 0));

    // That she skips November is, though she said it before.
    rent.a_second_goes_by();
    alice_skips(&rent, "2026-11").await;
    assert_eq!(rent.lowered().await, []);
}

async fn alice_skips(rent: &Rent, month: &str) {
    let ledger = rent.world.server.app_state().ledger;
    let (alice, month) = (&rent.world.alice, month.parse().unwrap());
    let skipped = SettlementKind::Skipped;
    let settled = ledger.settle_planned_item(alice, id(&rent.item), month, skipped);
    settled.await.unwrap();
}

/// The agent makes the weekly rent monthly, so three bills of November have no day any more. Alice
/// skips a month: that is a word on every bill the rent had in it, and on none of another month.
#[tokio::test]
async fn a_month_that_a_member_settles_ends_the_lines_of_its_gone_bills() {
    let rent = Rent::weekly().await;
    let days = json!({"schedule": monthly(NOVEMBER)});
    rent.agent_patches(days).await;
    let gone = [SECOND, THIRD, "2026-11-26"].map(|on| (on.to_owned(), 1_000, 0));
    for (month, left) in [("2026-12", &gone[..]), ("2026-11", &[])] {
        rent.a_second_goes_by();
        alice_skips(&rent, month).await;
        let mut listed = rent.lowered().await;
        listed.sort();
        assert_eq!(listed, left, "{month}");
    }
}

/// The agent plans 400 for the four bills of November and Alice says that the rent ended on the 26th,
/// or gives its schedule that end: that is about the last of them and no other, and so is that it goes
/// on.
#[tokio::test]
async fn that_the_item_ended_is_no_word_on_the_bills_before() {
    for by_schedule in [false, true] {
        let rent = Rent::weekly().await;
        rent.agent_plans(400).await;
        let days = [NOVEMBER, SECOND, THIRD, "2026-11-26"];
        let mut cut: Vec<_> = days.map(|on| (on.to_owned(), 1_000, 400)).into();
        for (on, end_on) in [
            (json!("2026-11-26"), json!("2026-11-25")),
            (json!(null), json!(null)),
        ] {
            let mut listed = rent.lowered().await;
            listed.sort();
            assert_eq!(listed, cut, "before {on}, by schedule {by_schedule}");
            rent.a_second_goes_by();
            if by_schedule {
                let mut schedule = weekly();
                schedule["end_on"] = end_on;
                rent.change(&json!({"schedule": schedule})).await;
            } else {
                rent.alice_tells(ended(on)).await;
            }
            cut.truncate(3);
        }
        let mut listed = rent.lowered().await;
        listed.sort();
        assert_eq!(listed, cut, "it goes on, by schedule {by_schedule}");
    }
}

/// The agent links 900 of 16 November and says that they were all of it. It moves the household to
/// where that day hasn't come and back: the bill comes to 1,000 and to 900 again by the day alone,
/// which is nobody's write. The one line is of what the agent said.
#[tokio::test]
async fn a_change_of_the_zone_lists_nothing() {
    let rent = rent().await;
    let east = json!({"timezone": "Pacific/Kiritimati"});
    rent.world.settings(&east).await;
    let paid = rent.pay("2026-11-16", 900).await;
    let said = all_of_it(paid_by(NOVEMBER, paid), NOVEMBER);
    assert_eq!(rent.agent_tells(said).await.0, 200);
    let (agent, ledger) = (rent.agent().await, rent.world.server.app_state().ledger);
    for zone in [json!({"timezone": "UTC"}), east] {
        rent.a_second_goes_by();
        let patch = serde_json::from_value(zone.clone()).unwrap();
        let moved = ledger.update_forecast_settings(&agent, patch).await;
        moved.unwrap();
        assert_eq!(rent.lowered().await, november(1_000, 900), "{zone}");
    }
}

/// By the move west alone the bill comes to 1,000 again. That is nobody's write, so the line stays, and
/// one that is refused is none either. It ends with the next write that reaches the bill.
#[tokio::test]
async fn a_line_ends_with_a_write_and_not_with_one_that_is_refused() {
    let rent = rent().await;
    let east = json!({"timezone": "Pacific/Kiritimati"});
    rent.world.settings(&east).await;
    rent.alice_tells(answer(DECEMBER, "skipped")).await;
    let paid = rent.pay("2026-11-16", 900).await;
    let said = all_of_it(paid_by(NOVEMBER, paid), NOVEMBER);
    assert_eq!(rent.agent_tells(said).await.0, 200);
    rent.world.settings(&json!({"timezone": "UTC"})).await;
    assert_eq!(rent.stands(NOVEMBER).await, json!(["open", 1_000, 1_000]));

    let refused = rent.agent_tells(answer(DECEMBER, "still_owed")).await;
    assert_eq!(refused.0, 409);
    assert_eq!(rent.lowered().await, november(1_000, 900));

    rent.agent_plans(1_100).await;
    assert_eq!(rent.lowered().await, []);
    rent.world.settings(&east).await;
    assert_eq!(rent.lowered().await, [], "it ended for good");
}

/// One agent takes 300 off and another 300 more: each has a line of its own.
#[tokio::test]
async fn each_agent_has_what_it_took_off() {
    let rent = rent().await;
    rent.agent_plans(700).await;
    rent.a_second_goes_by();
    let other = rent.agent().await;
    let ledger = rent.world.server.app_state().ledger;
    let patch = serde_json::from_value(plans(400, "this_month")).unwrap();
    let changed = ledger.update_planned_item(&other, id(&rent.item), patch);
    changed.await.unwrap();

    let both = [november(700, 400), november(1_000, 700)].concat();
    assert_eq!(rent.lowered().await, both, "the latest first");
    let page = read(&rent, "/api/v1/bills").await;
    let shown = &page["lowered_by_agents"]["shown"];
    let [last, first] = [0, 1].map(|at| &shown[at]["lowered_by"]["agent"]);
    assert_eq!(*last, json!(other.agent()));
    assert_ne!(first, last);
}

/// Back at 1,000 dollars, neither the euros nor the dollars after them are a line.
#[tokio::test]
async fn a_currency_there_and_back_leaves_nothing() {
    let rent = rent().await;
    let euros = json!({
        "amount": {"minor_units": 700, "currency": "EUR"},
        "effective_from": "this_month",
    });
    rent.agent_patches(euros).await;
    assert_eq!(rent.lowered().await, november(1_000, 700));
    rent.a_second_goes_by();
    rent.agent_plans(1_000).await;
    assert_eq!(rent.lowered().await, []);
}

/// The lines of an item that is gone are found by its id. One without any isn't there.
#[tokio::test]
async fn the_lines_of_a_deleted_item_are_found_by_its_id() {
    for by_agent in [true, false] {
        let rent = rent().await;
        let uri = format!("/api/v1/bills?item={}", rent.item.as_str().unwrap());
        if by_agent {
            let deleted = rent.agent_asks(Method::DELETE, None).await;
            assert!(deleted.0.is_success());
            let page = read(&rent, &uri).await;
            let shown = &page["lowered_by_agents"]["shown"];
            assert_eq!(shown[0]["before"]["minor_units"], 1_000);
            assert_eq!([&page["items"], &page["plan_items"]], [&json!([]); 2]);
        } else {
            let ledger = rent.world.server.app_state().ledger;
            let deleted = ledger.delete_planned_item(&rent.world.alice, id(&rent.item));
            deleted.await.unwrap();
            let (world, admin) = (&rent.world, &rent.world.admin);
            let sent = world.send(Method::GET, &uri, admin, None).await;
            assert_eq!(sent.0, 404);
        }
    }
}

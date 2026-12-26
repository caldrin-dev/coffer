//! Turns that once went wrong, or that only seldom meet at random, one test for each.

use super::*;

/// Turns that once repriced a bill that was paid. Alice says that the 100 of 16 November paid the bill
/// of the 12th and are what the rent costs now, and moves the household to where it is still the
/// 15th. Until their day comes again the 100 pay nothing. That undoes nothing: whatever is planned
/// meanwhile, and whatever a bank corrects beside it, the bill costs the 100 that it was paid at.
#[tokio::test]
async fn a_paid_bill_keeps_its_amount_until_the_day_of_its_payment_comes_again() {
    let home = Household::new(true).await;
    let turn = |kind, payment, on| Move {
        kind,
        payment,
        on,
        by_agent: false,
    };
    let (plans_1_200, less) = (13, 1);
    // What the bill costs, what is paid of it and what is left after each turn.
    let turns = [
        ("costs now", turn(COSTS_NOW, 2, 1), ["paid"], [100, 100, 0]),
        ("west", turn(MOVES_WEST, 0, 0), ["open"], [100, 0, 100]),
        (
            "800",
            turn(COSTS_ABOUT_WHAT_IS_PAID, 0, 0),
            ["open"],
            [100, 0, 100],
        ),
        (
            "the bank",
            turn(bank::CORRECTS, 0, less),
            ["open"],
            [100, 0, 100],
        ),
        ("1,200", turn(plans_1_200, 0, 0), ["open"], [100, 0, 100]),
        ("east", turn(MOVES_EAST, 0, 0), ["paid"], [100, 100, 0]),
    ];
    for (name, one, [state], [amount, paid, left]) in turns {
        let second = jiff::SignedDuration::from_secs(1);
        home.rent.world.server.clock.advance(second);
        if one.is_a_banks() {
            home.banks_turn(&one).await;
        } else {
            home.turn(&one, &home.rent.world.alice).await.unwrap();
        }

        let shown = home.rent.shown().await;
        let mut bills = shown["bills"].as_array().unwrap().iter();
        let bill = bills.find(|bill| bill["due_on"] == "2026-11-12").unwrap();
        let stands = ["amount", "paid", "left"].map(|of| &bill[of]["minor_units"]);
        assert_eq!(json!(stands), json!([amount, paid, left]), "{name}");
        assert_eq!(bill["state"], state, "{name}");
    }
}

/// The rent was paid until the bank took 2 off a payment of it, so it goes on costing the 800 it was
/// paid at, whatever is planned since. An agent pauses it, and Alice says that this payment didn't pay
/// it. coffer's link stays until the rent is taken up again and pays nothing from then on, so the bill
/// costs what is planned.
#[tokio::test]
async fn a_payment_refused_while_the_rent_is_paused_pays_nothing_beside_its_link() {
    let turn = |kind, on, by_agent| Move {
        kind,
        payment: 0,
        on,
        by_agent,
    };
    let (plans_1_200, refuses, less) = (13, 1, 1);
    let turns = vec![
        turn(COSTS_ABOUT_WHAT_IS_PAID, 0, false),
        turn(bank::CORRECTS, less, false),
        turn(plans_1_200, 0, false),
        turn(PAUSES, 0, true),
        turn(refuses, 0, false),
        turn(RESUMES, 0, false),
    ];
    members_words_stand(false, false, turns).await;
}

/// Turns that once left a link that wasn't the member's: an agent ends the rent in November, and
/// Alice says that what paid it was all of it, that it is still owed, and at once that the payment
/// may pay again and was all of it.
#[tokio::test]
async fn a_bill_owed_again_and_then_paid_in_full_is_whole_the_members() {
    let turn = |kind, by_agent| Move {
        kind,
        payment: 0,
        on: 0,
        by_agent,
    };
    let still_owed = 6;
    let turns = vec![
        turn(ENDS_IN_NOVEMBER, true),
        turn(ALL_OF_IT, false),
        turn(still_owed, false),
        turn(ALLOWS_ALL_OF_IT, false),
    ];
    members_words_stand(false, false, turns).await;
}

/// Turns that once dropped an answer of the member's: she settles November, whose four bills are then
/// paid in the same words, and says that the first is still owed. An agent has the weeks begin a week
/// later, so the last bill has no day, and the one before it comes to its day with the same answer.
#[tokio::test]
async fn an_answer_isnt_dropped_for_another_in_the_same_words() {
    let turn = |kind, by_agent| Move {
        kind,
        payment: 0,
        on: 0,
        by_agent,
    };
    let (links, still_owed, settles) = (0, 6, 8);
    let begins_a_week_later = 22;
    let turns = vec![
        turn(settles, false),
        turn(still_owed, false),
        turn(links, true),
        turn(begins_a_week_later, true),
    ];
    members_words_stand(true, false, turns).await;
}

/// Alice skips the last bill of November, and an agent the one before it. The agent has the weeks
/// begin a week later: her word would stand on the same day, for the bill before hers.
#[tokio::test]
async fn an_answer_never_stands_for_the_bill_that_comes_to_its_day() {
    let turn = |kind, on, by_agent| Move {
        kind,
        payment: 0,
        on,
        by_agent,
    };
    let (skips, begins_a_week_later) = (5, 22);
    let turns = vec![
        turn(skips, 3, false),
        turn(skips, 2, true),
        turn(begins_a_week_later, 0, true),
    ];
    members_words_stand(true, false, turns).await;
}

/// Alice skips the rent of December and ends the rent in November, so her word waits on 5 December. An
/// agent has the rent fall on the 8th, makes a budget of it, and has that fall on the 5th: a budget has
/// no bill to take the day, so her word is there still as the rent is a bill again.
#[tokio::test]
async fn an_answer_waits_on_its_day_while_the_rent_is_a_budget() {
    let turn = |kind, on, by_agent| Move {
        kind,
        payment: 0,
        on,
        by_agent,
    };
    let (skips_the_month, on_the_8th, on_the_5th) = (9, 15, 16);
    let turns = vec![
        turn(skips_the_month, 1, false),
        turn(ENDS_IN_NOVEMBER, 0, false),
        turn(on_the_8th, 0, true),
        turn(IS_A_BUDGET, 0, true),
        turn(on_the_5th, 0, true),
        turn(IS_A_BILL, 0, true),
    ];
    members_words_stand(false, false, turns).await;
}

/// Alice says that what paid the rent was all of it, and leaves the account out, so nothing that
/// counts pays it. An agent says that it is paid outside, before or after that, and takes it back:
/// the bill may open again, as only the agent had closed it.
#[tokio::test]
async fn a_bill_held_closed_by_an_agents_paid_outside_opens_as_it_goes() {
    // Of the first bill, from its own day on.
    let turn = |kind, by_agent| Move {
        kind,
        payment: 0,
        on: 2,
        by_agent,
    };
    let of_each = [
        turn(PAID_OUTSIDE, true),
        turn(LEAVES_THE_ACCOUNT_OUT, false),
    ];
    for is_said_first in [true, false] {
        let mut turns = of_each.to_vec();
        if !is_said_first {
            turns.reverse();
        }
        turns.insert(0, turn(ALL_OF_IT, false));
        turns.push(turn(SEEN_AGAIN, true));
        members_words_stand(false, true, turns).await;
    }
}

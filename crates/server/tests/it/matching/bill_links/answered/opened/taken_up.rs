//! While an item is paused, an agent's write is held to what taking the item up again today would
//! make of its bills: the months it was paused through owe nothing, so what came meanwhile pays the
//! bill that a member closed.

use proptest::prelude::*;

use super::*;

impl Rent {
    /// Moves the clock on to noon of that day, where the household is.
    fn goes_on_to(&self, day: Date) {
        let clock = &self.world.server.clock;
        let noon = day.at(12, 0, 0, 0).in_tz("UTC").unwrap().timestamp();
        clock.advance(noon.duration_since(clock.now()));
    }

    /// What an agent's write is held to now, and would be one and two months later, is what taking
    /// the paused items up again then makes of the bills.
    pub(in super::super) async fn taking_up_is_as_tried(&self) {
        let now = self.world.server.clock.now();
        for days in [0, 35, 70] {
            let at = now + jiff::SignedDuration::from_hours(24 * days);
            let both = self
                .world
                .server
                .bills_tried_and_taken_up(&self.world.alice, at);
            let [tried, taken_up] = both.await;
            assert!(
                tried == taken_up,
                "{days} days on, the trial says otherwise"
            );
        }
    }
}

impl Closed {
    /// November is open again, and nothing there is would pay it.
    async fn open() -> Self {
        let hers = Self::new(Rests::Amount, true).await;
        hers.alice_files().await;
        assert_eq!(hers.rent.status(NOVEMBER).await, "open");
        hers
    }

    /// The agent may delete the later payment, or may not as it is to pay Alice's bill, which it
    /// then does.
    async fn deletes_what_came(&self, may: bool, case: &str) {
        let done = self.go(Way::Deletes).await;
        if may {
            assert!(done.0.is_success(), "{case}: it pays no bill she closed");
        } else {
            let detail = detail_of(&done, case);
            assert!(detail.contains(NOVEMBER), "{case}: which bill");
        }
        self.rent.taking_up_is_as_tried().await;
        self.agent_sets_active(true).await;
        let is = if may { "open" } else { "paid" };
        assert_eq!(self.rent.status(NOVEMBER).await, is, "{case}");
    }
}

/// Paused in November, and 1,000 come on 2 December. In January nobody owes December any more, so
/// they are to pay November, and not the bill of the nearer day.
#[tokio::test]
async fn a_month_that_nobody_owes_takes_no_payment_from_a_members_bill() {
    let mut hers = Closed::open().await;
    hers.agent_sets_active(false).await;
    hers.rent.goes_on_to(date(2026, 12, 3));
    hers.later = hers.rent.type_in("2026-12-02", 1_000).await;
    hers.rent.goes_on_to(date(2027, 1, 10));

    hers.deletes_what_came(false, "paused since November").await;
}

/// The pause that took December is over, and the item is paused again: December stays forgiven.
#[tokio::test]
async fn a_month_of_an_earlier_pause_takes_no_payment_either() {
    let mut hers = Closed::open().await;
    hers.agent_sets_active(false).await;
    hers.rent.goes_on_to(date(2027, 1, 10));
    hers.agent_sets_active(true).await;
    hers.agent_sets_active(false).await;
    hers.later = hers.rent.type_in("2026-12-02", 1_000).await;

    hers.deletes_what_came(false, "paused again in January")
        .await;
}

/// Taken up on the last day of December, the item owes December, and the payment is that bill's. A
/// day later it is November's.
#[tokio::test]
async fn which_months_are_owed_changes_with_the_month() {
    for (day, may) in [(date(2026, 12, 31), true), (date(2027, 1, 1), false)] {
        let mut hers = Closed::open().await;
        hers.agent_sets_active(false).await;
        hers.rent.goes_on_to(date(2026, 12, 3));
        hers.later = hers.rent.type_in("2026-12-02", 1_000).await;
        hers.rent.goes_on_to(day);

        hers.deletes_what_came(may, &day.to_string()).await;
    }
}

/// What happens next to a rent whose November Alice closed.
#[derive(Debug, Clone, Copy)]
enum Next {
    DaysPass(i64),
    IsPaused,
    IsTakenUp,
    /// So many minor units, posted so many days ago.
    Comes(i64, i64),
    /// It is due on that day of each month from now on.
    FallsOn(i8),
    AnotherBill,
}

/// It begins with a pause of some days, as only what comes during one is tried out.
fn story() -> impl Strategy<Value = Vec<Next>> {
    let amounts = proptest::sample::select(vec![1_000, 1_000, 1_000, 920, 500]);
    let next = prop_oneof![
        3 => (1..45_i64).prop_map(Next::DaysPass),
        3 => Just(Next::IsPaused),
        1 => Just(Next::IsTakenUp),
        4 => (amounts, 0..20_i64).prop_map(|(paid, ago)| Next::Comes(paid, ago)),
        1 => (1..28_i8).prop_map(Next::FallsOn),
        1 => Just(Next::AnotherBill),
    ];
    let more = proptest::collection::vec(next, 2..8);
    (5..45_i64, more).prop_map(|(days, more)| {
        let first = [Next::IsPaused, Next::DaysPass(days)];
        first.into_iter().chain(more).collect()
    })
}

async fn is_as_tried_all_along(is_by_name: bool, story: Vec<Next>) {
    let hers = Closed::open().await;
    let rent = &hers.rent;
    if is_by_name {
        rent.confirm_name().await;
    }
    let ledger = rent.world.server.app_state().ledger;
    let changes = async |patch: Value| {
        let patch = serde_json::from_value(patch).unwrap();
        // What was linked or said may be in the way of another day: then it stays.
        let changed = ledger.update_planned_item(&rent.world.alice, id(&rent.item), patch);
        let _ = changed.await;
    };
    for next in story {
        let clock = &rent.world.server.clock;
        clock.advance(jiff::SignedDuration::from_secs(1));
        let today = clock.now().in_tz("UTC").unwrap().date();
        match next {
            Next::DaysPass(days) => clock.advance(jiff::SignedDuration::from_hours(24 * days)),
            Next::IsPaused => changes(json!({"active": false})).await,
            Next::IsTakenUp => changes(json!({"active": true})).await,
            Next::Comes(paid, ago) => {
                let on = today.checked_sub(jiff::Span::new().days(ago)).unwrap();
                rent.insert(rent.checking, on, -paid, "Purchase").await;
            }
            Next::FallsOn(day) => {
                changes(json!({"schedule": monthly(&date(2026, 11, day).to_string())})).await;
            }
            Next::AnotherBill => {
                let body = outflow("Garage", 1_000, rent.category, &monthly(DECEMBER));
                let sent = hers.agent_sends(Method::POST, "/api/v1/plan-items", &body);
                let sent = sent.await;
                // It may be the one that would get what came for the bill Alice closed.
                if !sent.0.is_success() {
                    let detail = detail_of(&sent, "another bill");
                    assert!(detail.contains(NOVEMBER), "another bill: which it opens");
                }
            }
        }
        rent.taking_up_is_as_tried().await;
    }
}

proptest! {
    #![proptest_config(Config::with_cases(8))]

    #[test]
    fn taking_an_item_up_again_does_what_was_tried(
        is_by_name in any::<bool>(),
        story in story(),
    ) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(is_as_tried_all_along(is_by_name, story));
    }
}

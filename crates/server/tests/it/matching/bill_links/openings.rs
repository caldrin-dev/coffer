//! What each budget carried into the month of the upgrade (bill matching design §12), against what
//! its bucket shows: as long as November spent and covered nothing, the two are the same.

use coffer_domain::ids::CoverId;
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::CoverSource;
use coffer_store::CoverRecord;

use super::first::{run_job, upgraded, waiting};
use super::moved::{USD_10, due};
use super::*;

/// A budget: its category, amount, first day and how many months apart it repeats.
type Budget = (&'static str, i64, &'static str, u8);

/// What was spent on a day, by category.
type Spent = (&'static str, &'static [(&'static str, i64)]);

struct Home {
    rent: Rent,
    categories: Vec<(&'static str, CategoryId)>,
}

impl Home {
    async fn new() -> Self {
        let rent = due(USD_10, &monthly("2026-11-05")).await;
        let mut categories = Vec::new();
        for name in ["clothes", "books"] {
            categories.push((name, rent.world.expense(name).await));
        }
        Self { rent, categories }
    }

    fn category(&self, name: &str) -> CategoryId {
        self.categories.iter().find(|one| one.0 == name).unwrap().1
    }

    async fn plan(&self, (category, amount, from, every): Budget, spending: &str) -> PlannedItemId {
        let schedule = json!({"type": "recurring", "every": every, "unit": "months",
                              "anchor_on": from});
        let mut body = outflow("Planned", amount, self.category(category), &schedule);
        body["spending"] = json!(spending);
        body["tier"] = json!("flexible");
        id(&self.rent.world.item(&body).await)
    }

    async fn spend(&self, (on, parts): Spent) {
        let whole = parts.iter().map(|one| one.1).sum();
        let paid = self.rent.type_in(on, whole).await;
        let parts = parts
            .iter()
            .map(|&(name, minor)| json!({"category": self.category(name), "minor_units": -minor}));
        let splits = json!({"splits": parts.collect::<Vec<_>>()});
        let uri = format!("/api/v1/transactions/{paid}");
        let world = &self.rent.world;
        world.admin_send(Method::PATCH, &uri, &splits).await;
    }

    async fn change(&self, item: PlannedItemId, patch: &Value) {
        let uri = format!("/api/v1/plan-items/{item}");
        let world = &self.rent.world;
        world.admin_send(Method::PATCH, &uri, patch).await;
    }

    /// Made on 25 October.
    async fn cover(&self, from: PlannedItemId, to: PlannedItemId, minor_units: i64) {
        let world = &self.rent.world;
        let mut tx = world.server.store.begin().await.unwrap();
        tx.insert_cover(&CoverRecord {
            id: CoverId::new(),
            month: "2026-10".parse().unwrap(),
            on: date(2026, 10, 25),
            from: CoverSource::Bucket(from),
            to,
            amount: Money {
                minor_units,
                currency: Currency::parse("USD").unwrap(),
            },
            member: world.alice.member,
            agent: None,
            created_at: world.server.clock.now(),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// What the buckets of today's month show is left of `item`, below 0 when it is over.
    async fn shown(&self, item: PlannedItemId) -> i64 {
        let world = &self.rent.world;
        let ledger = world.server.app_state().ledger;
        let shown = ledger.buckets(&world.alice, None).await.unwrap();
        let shown = shown.buckets.iter().find(|one| one.item == item).unwrap();
        shown.left.minor_units - shown.over.minor_units
    }

    /// What was stored for November, in the order of `items`, and of no other.
    async fn opened(&self, items: &[PlannedItemId]) -> Vec<i64> {
        let openings = self.rent.world.server.store.budget_openings();
        let openings = openings.await.unwrap();
        assert_eq!(openings.len(), items.len());
        let of = |item: &PlannedItemId| {
            let found = openings.iter().find(|one| one.item == *item).unwrap();
            assert_eq!(found.month.to_string(), "2026-11");
            found.left.minor_units
        };
        items.iter().map(of).collect()
    }
}

struct Case {
    name: &'static str,
    long: &'static [Budget],
    /// Budgets that repeat monthly.
    monthly: &'static [Budget],
    spent: &'static [Spent],
    /// From the first long budget to the second.
    covered: Option<i64>,
    left: &'static [i64],
}

const CASES: &[Case] = &[
    Case {
        name: "two of one category, from different months",
        long: &[
            ("clothes", 30_000, "2026-09-10", 3),
            ("clothes", 20_000, "2026-10-20", 12),
        ],
        monthly: &[],
        spent: &[
            ("2026-09-12", &[("clothes", 10_000)]),
            ("2026-10-21", &[("clothes", 25_000)]),
        ],
        covered: None,
        left: &[0, 15_000],
    },
    Case {
        name: "beside a monthly one",
        long: &[("clothes", 30_000, "2026-10-10", 3)],
        monthly: &[("clothes", 10_000, "2026-10-01", 1)],
        spent: &[("2026-10-21", &[("clothes", 25_000)])],
        covered: None,
        left: &[15_000],
    },
    Case {
        name: "a payment split between two",
        long: &[
            ("clothes", 30_000, "2026-10-10", 3),
            ("books", 10_000, "2026-10-12", 3),
        ],
        monthly: &[],
        spent: &[("2026-10-21", &[("clothes", 4_000), ("books", 12_000)])],
        covered: None,
        left: &[26_000, -2_000],
    },
    Case {
        name: "a cover between two",
        long: &[
            ("clothes", 30_000, "2026-10-10", 3),
            ("books", 10_000, "2026-10-12", 3),
        ],
        monthly: &[],
        spent: &[("2026-10-21", &[("clothes", 4_000), ("books", 12_000)])],
        covered: Some(1_500),
        left: &[24_500, -500],
    },
];

#[tokio::test]
async fn an_opening_is_what_the_bucket_shows() {
    for case in CASES {
        let name = case.name;
        let home = Home::new().await;
        let mut long = Vec::new();
        for budget in case.long {
            long.push(home.plan(*budget, "budget").await);
        }
        for budget in case.monthly {
            home.plan(*budget, "budget").await;
        }
        for spent in case.spent {
            home.spend(*spent).await;
        }
        if let Some(covered) = case.covered {
            home.cover(long[0], long[1], covered).await;
        }
        // What an account outside the forecast spent counts nowhere.
        let world = &home.rent.world;
        let left_out = json!({"include_in_forecast": false});
        let side = world.account_with("Side", "checking", "USD", left_out);
        let (side, clothes) = (side.await, home.category("clothes"));
        world.spend(side, "2026-10-22", 7_000, clothes).await;
        let mut shown = Vec::new();
        for budget in &long {
            shown.push(home.shown(*budget).await);
        }
        assert!(shown == case.left, "{name}: the buckets");
        upgraded(world).await;

        run_job(world).await.unwrap();

        assert!(home.opened(&long).await == shown, "{name}: the openings");
        assert_eq!(waiting(world).await, 0, "{name}");
    }
}

/// Clothes and books of a quarter are paused when the job runs, and a yearly budget of clothes
/// isn't. Each has an opening as if it alone were taken up, which leaves the yearly one's as it is.
#[tokio::test]
async fn a_paused_budget_has_the_opening_it_shows_once_taken_up() {
    for taken_up in ["clothes", "books"] {
        let home = Home::new().await;
        let world = &home.rent.world;
        let yearly = home.plan(("clothes", 20_000, "2026-10-20", 12), "budget");
        let yearly = yearly.await;
        let clothes = home.plan(("clothes", 30_000, "2026-10-10", 3), "budget");
        let clothes = clothes.await;
        let books = home
            .plan(("books", 10_000, "2026-09-12", 6), "budget")
            .await;
        home.spend(("2026-09-14", &[("books", 1_000)])).await;
        let spent = &[("clothes", 35_000), ("books", 3_000)];
        home.spend(("2026-10-21", spent)).await;
        for paused in [clothes, books] {
            home.change(paused, &json!({"active": false})).await;
        }
        let shown = home.shown(yearly).await;
        upgraded(world).await;

        run_job(world).await.unwrap();

        let opened = home.opened(&[yearly, clothes, books]).await;
        assert_eq!(opened, [shown, 0, 6_000], "{taken_up}");
        assert_eq!(shown, -15_000, "{taken_up}");
        assert_eq!(waiting(world).await, 0, "{taken_up}");

        let later = jiff::SignedDuration::from_hours(24 * 25);
        world.server.clock.advance(later);
        let (of, at) = if taken_up == "clothes" {
            (clothes, 1)
        } else {
            (books, 2)
        };
        home.change(of, &json!({"active": true})).await;
        assert_eq!(home.shown(of).await, opened[at], "{taken_up}");
    }
}

/// A bill of a quarter is made a budget before the job runs, or while it does, after it asked
/// which items are budgets.
#[tokio::test]
async fn a_bill_made_a_budget_has_an_opening() {
    for is_during in [false, true] {
        let home = Home::new().await;
        let world = &home.rent.world;
        let store = &world.server.store;
        let clothes = home.plan(("clothes", 30_000, "2026-10-10", 3), "bill");
        let clothes = clothes.await;
        home.spend(("2026-10-21", &[("clothes", 8_000)])).await;
        upgraded(world).await;
        if is_during {
            // The rent is the older of the two, so the job comes to it first.
            let changed = "CREATE TRIGGER made_a_budget AFTER DELETE ON bills_first_matching \
                 WHEN OLD.item_id = (SELECT min(id) FROM planned_items) \
                 BEGIN INSERT INTO planned_item_versions (item_id, seq, effective_from, \
                 written_on, amount_minor, currency, direction, category_id, spending, tier, \
                 is_approximate) SELECT item_id, 2, '2026-11', '2026-11-15', amount_minor, \
                 currency, direction, category_id, 'budget', tier, 0 \
                 FROM planned_item_versions WHERE amount_minor = 30000; END";
            let change = store.execute_unchecked_for_tests(changed, "");
            change.await.unwrap();
        } else {
            home.change(clothes, &json!({"spending": "budget"})).await;
        }

        run_job(world).await.unwrap();

        let shown = home.shown(clothes).await;
        assert_eq!(home.opened(&[clothes]).await, [shown], "{is_during}");
        assert_eq!(waiting(world).await, 0, "{is_during}");
    }
}

/// What a budget carried needs the whole plan, so it waits until all of it can be read.
#[tokio::test]
async fn budgets_wait_for_a_row_that_cannot_be_read() {
    let home = Home::new().await;
    let world = &home.rent.world;
    let store = &world.server.store;
    let clothes = home.plan(("clothes", 30_000, "2026-10-10", 3), "budget");
    let clothes = clothes.await;
    upgraded(world).await;
    let rent = home.rent.item.as_str().unwrap();
    let broken = "UPDATE planned_items SET name = '' WHERE id = ?";
    let broken = store.execute_unchecked_for_tests(broken, rent);
    broken.await.unwrap();
    run_job(world).await.unwrap();
    assert_eq!(home.opened(&[]).await, [0; 0]);
    assert_eq!(waiting(world).await, 2);

    let mended = "UPDATE planned_items SET name = 'Rent' WHERE id = ?";
    let mended = store.execute_unchecked_for_tests(mended, rent);
    mended.await.unwrap();
    run_job(world).await.unwrap();
    assert_eq!(home.opened(&[clothes]).await, [30_000]);
    assert_eq!(waiting(world).await, 0);
}

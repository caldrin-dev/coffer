//! Which goals a transaction's splits form offers: those whose target was in its currency in the
//! month it posted, as the API takes them, and always the one a part counts towards already. A form
//! saved as it was opened loses no link.

use coffer_domain::ids::{CategoryId, PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::transactions::SplitInput;
use coffer_server::ledger::plan_items::PlannedItemPatch;
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use jiff::civil::date;

use super::splits::goal;
use super::{World, account, assert_redirect, detail, world};
use crate::forced_links::force_splits;

/// A goal planned in dollars until December and in yen from January, the month of the test's day.
async fn in_yen_from_january(world: &World, category: CategoryId) -> PlannedItemId {
    let trip = goal(world, category).await;
    let in_yen = PlannedItemPatch {
        amount: Some(Money {
            minor_units: 100_000,
            currency: Currency::parse("JPY").unwrap(),
        }),
        ..PlannedItemPatch::default()
    };
    world
        .server
        .ledger
        .update_planned_item(&world.alice, trip, in_yen)
        .await
        .unwrap();
    trip
}

fn towards(goal: PlannedItemId, category: CategoryId, minor_units: i64) -> SplitInput {
    SplitInput {
        category,
        minor_units,
        goal: Some(goal),
    }
}

/// What a browser would send of the splits form in `page` if nobody touched it, but the token.
fn untouched(page: &str, path: &str) -> Vec<(String, String)> {
    let (_, after) = page.split_once(&format!("action=\"{path}\"")).unwrap();
    let (form, _) = after.split_once("</form>").unwrap();
    form.split("name=\"")
        .skip(1)
        .filter_map(|field| {
            let (name, rest) = field.split_once('"').unwrap();
            let value = match rest.split_once("</select>") {
                Some((options, _)) => options
                    .split("<option value=\"")
                    .skip(1)
                    .find(|option| option.split_once('>').unwrap().0.ends_with(" selected"))
                    .map(|option| option.split_once('"').unwrap().0),
                None => rest
                    .split_once('>')
                    .unwrap()
                    .0
                    .split_once("value=\"")
                    .map(|(_, value)| value.split_once('"').unwrap().0),
            };
            (name != "csrf").then(|| (name.to_owned(), value.unwrap_or_default().to_owned()))
        })
        .collect()
}

impl World {
    /// Opens the splits form of `id` and saves it as it is.
    async fn save_untouched(&mut self, id: TransactionId) {
        let path = format!("{}/splits", detail(id));
        let fields = untouched(&self.page(&detail(id)).await.body, &path);
        let fields: Vec<(&str, &str)> = fields
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let reply = self.post(&path, &fields).await;
        assert_redirect(&reply, &detail(id));
    }

    /// Whether the splits form of `id` offers `goal`.
    async fn offers(&mut self, id: TransactionId, goal: PlannedItemId) -> bool {
        let page = self.page(&detail(id)).await;
        page.body.contains(&format!("<option value=\"{goal}\""))
    }
}

#[tokio::test]
async fn saving_the_form_unchanged_keeps_a_link_to_a_goal_in_another_currency_since() {
    let mut world = world().await;
    let travel = world.category("Travel").await;
    let trip = in_yen_from_january(&world, travel).await;
    let id = world.manual(-3_600, "Airline", date(2026, 12, 20)).await;
    let linked = TransactionPatch {
        splits: Some(vec![towards(trip, travel, -3_600)]),
        payee: Patch::Absent,
        ..TransactionPatch::default()
    };
    world
        .server
        .ledger
        .update_transaction(&world.alice, id, linked)
        .await
        .unwrap();

    world.save_untouched(id).await;

    assert!(
        world.read(id).await["splits"][0]["goal"] == trip.to_string(),
        "the link stays"
    );
}

#[tokio::test]
async fn a_goal_is_offered_by_its_currency_in_the_month_posted() {
    let mut world = world().await;
    let travel = world.category("Travel").await;
    let trip = in_yen_from_january(&world, travel).await;
    let yen = account(&world.server, &world.alice, "Yen", "JPY").await;
    let (december, january) = (date(2026, 12, 20), date(2027, 1, 5));

    for (case, account, on, offered) in [
        ("dollars in December", world.cash, december, true),
        ("yen in December", yen, december, false),
        ("dollars in January", world.cash, january, false),
        ("yen in January", yen, january, true),
    ] {
        let id = world.manual_in(account, -3_600, "Airline", on).await;
        assert!(world.offers(id, trip).await == offered, "{case}");
    }
}

/// A link no form or API would take today is still the person's: it is shown, offered on its own
/// part alone, and kept.
#[tokio::test]
async fn a_part_keeps_the_goal_it_has_whatever_its_currency() {
    let mut world = world().await;
    let travel = world.category("Travel").await;
    let trip = in_yen_from_january(&world, travel).await;
    let id = world.manual(-3_600, "Airline", date(2027, 1, 5)).await;
    let splits = [towards(trip, travel, -3_600)];
    force_splits(&world.server, world.alice.member, &id.to_string(), &splits).await;

    let page = world.page(&detail(id)).await;
    assert!(
        page.body
            .matches(&format!("<option value=\"{trip}\""))
            .count()
            == 1,
        "on its own part alone"
    );
    world.save_untouched(id).await;

    assert!(
        world.read(id).await["splits"][0]["goal"] == trip.to_string(),
        "the link stays"
    );
}

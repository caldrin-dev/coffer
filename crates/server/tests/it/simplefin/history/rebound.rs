//! A bank account unbound and bound again while its bank is silent (spec §6.2, §8.4). What the
//! bank said is the bank's: a household ends up with what it has when it never unbinds.

use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::AccountId;
use coffer_domain::sync::SyncRunStatus;
use coffer_domain::transactions::ReviewStatus;
use coffer_store::MissingDays;

use super::{CARD, CHECKING, Household, Purchase};

impl Household {
    async fn unbinds(&self, account: AccountId) {
        let card = self.world.provider_account(CARD).await.id;
        let sync = &self.world.server.sync;
        sync.unbind(&self.world.alice, card, account).await.unwrap();
    }

    async fn binds_again(&self, account: AccountId) {
        let card = self.world.provider_account(CARD).await.id;
        let sync = &self.world.server.sync;
        sync.bind(&self.world.alice, card, account).await.unwrap();
    }

    /// The card's records that wait for it to be bound, a hold marked as one, sorted.
    async fn waiting(&self) -> Vec<String> {
        let card = self.world.provider_account(CARD).await.id;
        let mut tx = self.world.server.store.begin().await.unwrap();
        let held = tx.held_sources(card).await.unwrap();
        let mut held: Vec<String> = held
            .iter()
            .map(|source| {
                let form = if source.fields.pending { " (hold)" } else { "" };
                format!("{}{form}", source.fields.description.as_str())
            })
            .collect();
        held.sort();
        held
    }
}

/// What a household knows once its bank spoke again after 100 silent days.
#[derive(Debug, PartialEq)]
struct Known {
    missing: Vec<MissingDays>,
    run: SyncRunStatus,
    shops: Vec<String>,
}

/// The bridge drops an open hold as its bank falls silent for 100 days, of which the card is
/// unbound from the first day given and bound again after the second one.
async fn after_a_long_break(unbound: Option<(u32, u32)>) -> Known {
    let (home, card, _) = Household::two_banks().await;
    home.learns(CARD, vec![home.hold("HOTEL")]);
    home.sync().await;
    home.change(CARD, |account| account.purchases.clear());
    for day in 1..=100 {
        if unbound.is_some_and(|(from, _)| from == day) {
            home.unbinds(card).await;
        }
        home.live_with(CHECKING, 1).await;
        let away = unbound.is_some_and(|(from, until)| (from..=until).contains(&day));
        let known = if away {
            home.waiting().await
        } else {
            home.shops(card).await
        };
        assert_eq!(known, ["HOTEL (hold)"], "{unbound:?}, day {day}");
        assert_eq!(home.missing(CARD).await, [], "{unbound:?}, day {day}");
        if unbound.is_some_and(|(_, until)| until == day) {
            home.binds_again(card).await;
        }
    }
    home.day_passes();
    home.learns(CARD, vec![home.purchase(80, "MEANWHILE", "-20.00")]);
    let run = home.run().await.status;
    if unbound.is_some_and(|(_, until)| until > 100) {
        home.binds_again(card).await;
    }
    Known {
        missing: home.missing(CARD).await,
        run,
        shops: home.shops(card).await,
    }
}

/// The bank said nothing of the hold, so no sync of the break drops it, bound or not, and once
/// it speaks the same days are named as lost.
#[tokio::test]
async fn unbinding_across_a_break_changes_neither_the_days_named_nor_the_holds() {
    let bound = after_a_long_break(None).await;
    assert_eq!(bound.missing.len(), 1);
    assert_eq!(bound.run, SyncRunStatus::Partial);
    assert_eq!(bound.shops, ["MEANWHILE"]);

    // Within the break, from its first day on, and until after it. By day 95 what the bank last
    // said lies before the window, so no answer can say it again.
    for days in [(30, 60), (1, 100), (50, 101), (95, 98)] {
        assert_eq!(after_a_long_break(Some(days)).await, bound, "{days:?}");
    }
}

/// A charge that comes while the card is unbound posts its hold though the bank said nothing
/// more, as it does for a bound one. Another hold, which it says nothing of, stays.
#[tokio::test]
async fn a_charge_posts_its_hold_while_unbound_before_the_bank_says_more() {
    for (written_on, charged) in [(true, "-500.00"), (false, "-500.00"), (false, "-510.00")] {
        let case = format!("written on: {written_on}, {charged}");
        let (home, card, _) = Household::two_banks().await;
        let rental = Purchase {
            pending: true,
            ..home.purchase(0, "RENTAL", "-90.00")
        };
        home.learns(CARD, vec![home.hold("HOTEL"), rental]);
        home.sync().await;
        if written_on {
            home.files(&home.bought_at(card, "HOTEL").await).await;
        }
        home.day_passes();
        home.learns(CARD, Vec::new());
        home.sync().await;

        home.unbinds(card).await;
        home.day_passes();
        let hotel = home.purchase(2, "HOTEL", charged);
        home.change(CARD, |account| account.purchases = vec![hotel]);
        home.sync().await;
        assert_eq!(home.waiting().await, ["HOTEL", "RENTAL (hold)"], "{case}");

        home.binds_again(card).await;
        assert_eq!(home.shops(card).await, ["HOTEL", "RENTAL (hold)"], "{case}");
        let reviewed = home.bought_at(card, "HOTEL").await.review == ReviewStatus::Reviewed;
        assert_eq!(reviewed, written_on, "{case}");
    }
}

/// A card with an open hold, filed if `written_on`, that its bank still listed a day later,
/// when it last spoke: nothing dated before that day is it speaking again.
async fn with_an_open_hold(written_on: bool) -> (Household, AccountId, Purchase) {
    let (home, card, _) = Household::two_banks().await;
    let hold = home.hold("HOTEL");
    home.learns(CARD, vec![hold.clone()]);
    home.sync().await;
    if written_on {
        home.files(&home.bought_at(card, "HOTEL").await).await;
    }
    home.day_passes();
    home.learns(CARD, Vec::new());
    home.sync().await;
    (home, card, hold)
}

/// When the card of [`relisted_then_charged`] is unbound.
#[derive(Debug, Clone, Copy)]
enum Unbound {
    Never,
    BeforeTheNewListing,
    AfterTheNewListing,
}

/// A hold is listed again under a new id while its bank says nothing more, then charged with
/// a tip. Returns what the account shows, and whether the purchase is still filed.
async fn relisted_then_charged(unbound: Unbound, written_on: bool) -> (Vec<String>, bool) {
    let (home, card, hold) = with_an_open_hold(written_on).await;
    if matches!(unbound, Unbound::BeforeTheNewListing) {
        home.unbinds(card).await;
    }

    home.day_passes();
    let relisted = Purchase { listing: 1, ..hold };
    home.change(CARD, |account| account.purchases = vec![relisted]);
    home.sync().await;
    if matches!(unbound, Unbound::AfterTheNewListing) {
        home.unbinds(card).await;
    }

    home.day_passes();
    let charge = home.purchase(1, "HOTEL", "-510.00");
    home.change(CARD, |account| account.purchases = vec![charge]);
    home.sync().await;
    if !matches!(unbound, Unbound::Never) {
        assert_eq!(home.waiting().await, ["HOTEL"], "{unbound:?}, {written_on}");
        home.binds_again(card).await;
    }
    let all = home.world.transactions(card).await;
    let filed = all.iter().any(|txn| txn.review == ReviewStatus::Reviewed);
    (home.shops(card).await, filed)
}

/// The two listings are one hold, so the charge posts it and the purchase counts once, with
/// what someone wrote on it, whether the card was bound or not.
#[tokio::test]
async fn a_hold_listed_again_under_a_new_id_is_posted_by_its_charge_while_unbound() {
    for written_on in [true, false] {
        let bound = relisted_then_charged(Unbound::Never, written_on).await;
        assert_eq!(bound, (vec!["HOTEL".to_owned()], written_on));
        for unbound in [Unbound::BeforeTheNewListing, Unbound::AfterTheNewListing] {
            let known = relisted_then_charged(unbound, written_on).await;
            assert_eq!(known, bound, "{unbound:?}, written on: {written_on}");
        }
    }
}

/// Bound again before the charge comes, the hold and its new listing are still one purchase.
#[tokio::test]
async fn a_hold_listed_again_while_unbound_comes_back_as_one() {
    for written_on in [true, false] {
        let (home, card, hold) = with_an_open_hold(written_on).await;
        home.unbinds(card).await;

        home.day_passes();
        let relisted = Purchase { listing: 1, ..hold };
        home.change(CARD, |account| account.purchases = vec![relisted]);
        home.sync().await;
        home.binds_again(card).await;

        let shops = home.shops(card).await;
        assert_eq!(shops, ["HOTEL (hold)"], "written on: {written_on}");
    }
}

/// Two holds listed side by side are two purchases, however alike, and a new listing of one
/// takes the place of one only.
#[tokio::test]
async fn two_alike_holds_stay_two_while_unbound() {
    let (home, card, _) = Household::two_banks().await;
    let first = home.hold("HOTEL");
    let [second, third] = [1, 2].map(|listing| Purchase {
        listing,
        ..first.clone()
    });
    home.learns(CARD, vec![first.clone()]);
    home.sync().await;
    home.unbinds(card).await;

    home.day_passes();
    home.change(CARD, |account| {
        account.purchases = vec![first, second.clone()];
    });
    home.sync().await;
    assert_eq!(home.waiting().await, ["HOTEL (hold)", "HOTEL (hold)"]);

    home.day_passes();
    home.change(CARD, |account| account.purchases = vec![second, third]);
    home.sync().await;
    assert_eq!(home.waiting().await, ["HOTEL (hold)", "HOTEL (hold)"]);

    home.binds_again(card).await;
    assert_eq!(home.shops(card).await, ["HOTEL (hold)", "HOTEL (hold)"]);
}

/// The charge a hold was merged into can be another bank account's of the same connection, bound
/// to the account in the card's stead. It posted the hold too, still bound itself or not.
#[tokio::test]
async fn a_hold_merged_into_another_bank_accounts_charge_goes_while_unbound() {
    for both_unbound in [false, true] {
        let home = Household::new().await;
        home.opens(CARD);
        home.opens_at(super::OAK_BANK, CHECKING);
        home.sync().await;
        let card = home.world.bind(CARD, AccountKind::CreditCard).await;
        let checking = home.world.provider_account(CHECKING).await.id;
        let sync = &home.world.server.sync;
        let alice = &home.world.alice;
        let deposit = Purchase {
            pending: true,
            ..home.purchase(0, "INN DEPOSIT", "-35.00")
        };
        home.learns(CARD, vec![deposit]);
        home.learns(CHECKING, vec![home.purchase(0, "INN", "-20.00")]);
        home.sync().await;
        home.files(&home.bought_at(card, "INN DEPOSIT").await).await;
        home.unbinds(card).await;
        sync.bind(alice, checking, card).await.unwrap();
        home.merges(card, "INN", "INN DEPOSIT").await;
        if both_unbound {
            sync.unbind(alice, checking, card).await.unwrap();
        }

        home.change(CARD, |account| account.purchases.clear());
        home.live_with(CHECKING, 1).await;

        let waiting = home.waiting().await;
        assert_eq!(waiting, [""; 0], "both unbound: {both_unbound}");
        if both_unbound {
            sync.bind(alice, checking, card).await.unwrap();
        }
        let shops = home.shops(card).await;
        assert_eq!(shops, ["INN"], "both unbound: {both_unbound}");
    }
}

/// A hold merged into its charge goes as soon as an answer leaves it out, bound or not: the
/// charge posted it.
#[tokio::test]
async fn a_hold_merged_into_its_charge_goes_while_unbound() {
    let (home, card, _) = Household::two_banks().await;
    let deposit = Purchase {
        pending: true,
        ..home.purchase(0, "INN DEPOSIT", "-35.00")
    };
    home.learns(CARD, vec![home.purchase(0, "INN", "-20.00"), deposit]);
    home.sync().await;
    home.merges(card, "INN", "INN DEPOSIT").await;
    home.unbinds(card).await;

    home.change(CARD, |account| account.purchases.retain(|one| !one.pending));
    home.live_with(CHECKING, 1).await;

    assert_eq!(home.waiting().await, ["INN"]);
    home.binds_again(card).await;
    assert_eq!(home.shops(card).await, ["INN"]);
}

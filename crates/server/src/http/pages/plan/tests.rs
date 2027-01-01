//! The plan page's content as someone who may read the plan but not change it sees it. Every
//! signed-in member may change the plan today, so the router can't show this one.

use std::collections::{BTreeMap, HashMap};

use super::edit::ItemPage;
use crate::ledger::bill_names::BillSaidBy;
use crate::ledger::bills::{
    AutopayWord, AutopayWords, BilledItemView, BillsByItem, BillsOfItem, HowPaid, IdleLinks,
    PaidFromWords, RefusedPayments,
};
use coffer_domain::ids::{AgentTokenId, CategoryId, MemberId, PlannedItemId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{IntervalUnit, PlanDirection, PlanSchedule, PlanSpending, PlanTier};
use jiff::Timestamp;
use jiff::civil::date;

use super::form::Choices;
use super::{Names, content};
use crate::ledger::plan_items::PlannedItemView;
use crate::themes::Look;

fn budget(name: &str, tier: PlanTier) -> PlannedItemView {
    PlannedItemView {
        id: PlannedItemId::new(),
        name: name.to_owned(),
        category: CategoryId::new(),
        category_name: "Household".to_owned(),
        amount: Money {
            minor_units: 40_000,
            currency: Currency::parse("USD").expect("a known currency"),
        },
        direction: PlanDirection::Outflow,
        account_hint: None,
        notes: None,
        active: true,
        schedule: PlanSchedule::Recurring {
            every: 1,
            unit: IntervalUnit::Months,
            anchor_on: date(2026, 11, 1),
            end_on: None,
        },
        spending: Some(PlanSpending::Budget),
        tier: Some(tier),
        settlements: Vec::new(),
        versions: Vec::new(),
        schedules: Vec::new(),
        goal: None,
        created_at: Timestamp::UNIX_EPOCH,
        updated_at: Timestamp::UNIX_EPOCH,
    }
}

#[test]
fn a_viewer_sees_tiers_but_no_form() {
    let items = [
        budget("Groceries", PlanTier::Essentials),
        budget("Hobbies", PlanTier::Flexible),
    ];
    let names = Names {
        categories: HashMap::new(),
        accounts: HashMap::new(),
        this_month: "2026-11".parse().expect("a month"),
    };
    let choices = Choices {
        groups: &[],
        accounts: &[],
        currency: None,
    };

    let drawn = |csrf: Option<&str>| {
        let listed = super::list::Listed {
            items: &items,
            names: &names,
            goals: &HashMap::new(),
            bills: None,
            can_write: csrf.is_some(),
        };
        content(Look::default(), &listed, &choices, csrf).into_string()
    };

    let page = drawn(None);

    assert!(page.contains(
        "<span class=\"tier-mark tier-essentials\" aria-hidden=\"true\"></span> Essentials</span>"
    ));
    assert!(page.contains(
        "<span class=\"tier-mark tier-flexible\" aria-hidden=\"true\"></span> Flexible</span>"
    ));
    assert!(!page.contains("<form"), "no form to change anything");
    assert!(!page.contains("name=\"tier\""), "no tier to choose");
    assert!(!page.contains("Add a planned item"));
    assert!(
        drawn(Some("token")).contains("Add a planned item"),
        "someone who may write adds items"
    );
}

/// The bills of `item`, of which an agent said that somebody has to pay them.
fn paid_by_hand(item: PlannedItemId) -> BillsByItem {
    let said = AutopayWord {
        value: Some(false),
        from: Some(date(2026, 11, 1)),
        said_by: BillSaidBy {
            member: MemberId::new(),
            agent: Some(AgentTokenId::new()),
            at: Timestamp::UNIX_EPOCH,
        },
    };
    let how_paid = HowPaid {
        autopay: AutopayWords {
            now: Some(said),
            waiting: Vec::new(),
        },
        paid_from: PaidFromWords {
            now: None,
            waiting: Vec::new(),
        },
    };
    let of = BillsOfItem {
        item: BilledItemView {
            item,
            name: None,
            revision: String::new(),
            paused: false,
            matching_failed: false,
            links_not_counted: IdleLinks {
                shown: Vec::new(),
                others: 0,
            },
            refused_payments: RefusedPayments {
                shown: Vec::new(),
                others: 0,
            },
            ended: None,
            paid_outside: None,
            how_paid,
            last_paid_from: None,
        },
        next: None,
        to_come: Vec::new(),
        ahead: None,
        latest: None,
        is_month_paid: false,
        open: Vec::new(),
    };
    BillsByItem::of_these(date(2026, 11, 15), [of])
}

#[test]
fn a_viewer_sees_how_a_bill_is_paid_but_no_form() {
    let mut rent = budget("Rent", PlanTier::MustPay);
    rent.spending = Some(PlanSpending::Bill);
    let bills = paid_by_hand(rent.id);
    let names = Names {
        categories: HashMap::new(),
        accounts: HashMap::new(),
        this_month: "2026-11".parse().expect("a month"),
    };
    let choices = Choices {
        groups: &[],
        accounts: &[],
        currency: None,
    };
    let drawn = ItemPage {
        item: &rent,
        bills: Some(&bills),
        members: &BTreeMap::new(),
        names: &names,
        choices: &choices,
        returned: None,
    };
    let page = |csrf| drawn.content(csrf).expect("a page").into_string();

    let viewer = page(None);

    assert!(viewer.contains("You pay it") && viewer.contains("An agent said it"));
    assert!(!viewer.contains("<form") && !viewer.contains("class=\"btn"));
    assert!(page(Some("token")).contains("/how-paid#correct"));
}

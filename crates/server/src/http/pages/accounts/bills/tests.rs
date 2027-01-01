//! What someone who may read the bills but not change the plan sees of them, and someone who may not
//! read them. Every signed-in member may do both today, so the router can't show these.

use coffer_domain::ids::PlannedItemId;
use jiff::civil::date;

use super::*;
use crate::ledger::bills::BillsByItem;

/// Rent, paid from the account, with a form that came back for whoever may send one.
fn rent(accounts: Option<Vec<AccountView>>) -> Paid {
    let bill = PaidBill {
        item: PlannedItemId::new(),
        name: "Rent".to_owned(),
        row: html! { li { "Rent" } },
        is_over: false,
        autopay: Some(true),
        autopay_stays: true,
        goes: None,
    };
    Paid {
        of: AccountBills {
            read: BillsByItem::of_these(date(2026, 11, 15), []),
            items: Vec::new(),
            has_unreadable: false,
            day: date(2026, 12, 1),
            days: (date(2026, 10, 1), date(2026, 12, 31)),
            shown: String::new(),
        },
        bills: vec![bill],
        accounts,
        returned: Some(Returned {
            to: String::new(),
            from: String::new(),
            why: Notice::new(StatusCode::UNPROCESSABLE_ENTITY, NOT_CHOSEN),
        }),
    }
}

#[test]
fn a_viewer_sees_the_bills_but_no_form_to_move_them() {
    let viewer = rent(None);

    assert!(!viewer.has_form());
    let list = viewer.list().into_string();
    assert!(list.contains("<li>Rent</li>"));
    assert!(list.contains("Nothing here is for you to pay: it is on autopay."));
    let closing = viewer.before_closing().into_string();
    assert!(closing.contains("Rent is still paid from it."));
    assert!(!closing.contains("#move-bills") && closing.contains("#bills-it-pays"));

    let writer = rent(Some(Vec::new()));
    assert!(writer.has_form());
    assert!(
        writer
            .before_closing()
            .into_string()
            .contains("#move-bills")
    );
}

#[test]
fn whoever_may_not_read_the_bills_is_told_nothing_and_a_failure_is_said() {
    assert_eq!(Bills::Hidden.before_closing().into_string(), "");
    let failed = Bills::Failed.before_closing().into_string();
    assert!(failed.contains("can't be shown right now"));
}

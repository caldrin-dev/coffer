//! "Nobody" as an answer (buyers design §2): the details form draws it as it draws a purchase
//! nobody said anything of, so no form sent for another reason may store it or take it away.

use coffer_domain::ids::TransactionId;
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use coffer_server::testkit::browser::Reply;
use jiff::civil::date;

use super::{World, assert_redirect, detail, world};

/// What a browser sends of the details form as the page drew it, but for the notes.
fn details_as_drawn(page: &Reply, notes: &str) -> Vec<(&'static str, String)> {
    let was = |name: &str| page.between(&format!("name=\"{name}\" value=\""), "\"");
    let choices = page.between("name=\"assignee\"", "</select>");
    let (before, _) = choices.split_once("\" selected").unwrap();
    let (_, chosen) = before.rsplit_once("value=\"").unwrap();
    vec![
        ("payee", was("payee_was")),
        ("payee_was", was("payee_was")),
        ("notes", notes.to_owned()),
        ("notes_was", was("notes_was")),
        ("assignee", chosen.to_owned()),
        ("assignee_was", was("assignee_was")),
    ]
}

impl World {
    async fn says_nobody(&self, id: TransactionId) {
        let nobody = TransactionPatch {
            assignee: Patch::Clear,
            ..TransactionPatch::default()
        };
        let ledger = &self.server.ledger;
        let said = ledger.update_transaction(&self.alice, id, nobody).await;
        said.unwrap();
    }

    async fn sends(&mut self, id: TransactionId, form: &str, fields: Vec<(&'static str, String)>) {
        let fields: Vec<(&str, &str)> = fields
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let reply = self.post(&format!("{}/{form}", detail(id)), &fields).await;
        assert_redirect(&reply, &detail(id));
    }
}

#[tokio::test]
async fn a_form_sent_for_another_reason_neither_says_nobody_nor_takes_it_back() {
    let mut world = world().await;
    let food = world.category("Food").await.to_string();
    for (case, said) in [("nothing said", false), ("nobody chosen", true)] {
        let id = world.manual(-1_250, "Bakery", date(2026, 10, 2)).await;
        if said {
            world.says_nobody(id).await;
        }
        let before = world.server.store.get_transaction(id).await.unwrap();
        assert_eq!(before.assigned.is_some(), said, "{case}");

        let page = world.page(&detail(id)).await;
        let sent = details_as_drawn(&page, "for the party");
        assert!(sent[4].1.is_empty(), "{case}: the form draws Nobody");
        world.sends(id, "details", sent).await;
        let sent = vec![("category", food.clone()), ("reviewed", "yes".into())];
        world.sends(id, "category", sent).await;
        let sent = vec![("category_0", food.clone()), ("amount_0", "12.50".into())];
        world.sends(id, "splits", sent).await;
        let page = world.page(&detail(id)).await;
        let revision = page.between("name=\"revision\" value=\"", "\"");
        let order = "amazon.com:112-1234567-1234567".to_owned();
        let sent = vec![("revision", revision), ("order_0", order)];
        world.sends(id, "orders", sent).await;
        let sent = vec![("review", "unreviewed".into())];
        world.sends(id, "review", sent).await;
        let pick = format!("pick_{id}");
        let sent = [("review", "reviewed"), ("back", ""), (&pick, "yes")];
        let reply = world.post("/transactions/batch", &sent).await;
        assert_redirect(&reply, super::LIST);

        let after = world.server.store.get_transaction(id).await.unwrap();
        // Each form did arrive.
        assert!(after.notes.is_some() && after.orders.is_some(), "{case}");
        assert!(after.reviewed.is_some() && after.splits.len() == 1);
        assert!(after.assigned == before.assigned, "{case}: who said it");
        assert!(after.assignee.is_none(), "{case}: the assignee");
        assert!(after.person == before.person, "{case}: the person shown");
    }
}

//! What taking a statement back does to the orders of purchases (order links design §2, the
//! statement import design, §6): a person's keep their purchase, an agent's go with it, said in
//! the audit log, and a preview holds only while they are as they were.

use coffer_domain::identity::Via;
use coffer_domain::ids::TransactionId;
use coffer_server::ledger::LedgerError;
use coffer_server::sync::statements::ImportError;
use coffer_store::SaidBy;
use jiff::civil::date;

use super::guards::contents;
use super::{COFFEE, STORE, World, world};
use crate::orders::{X, Y, agent, give, list, of, person, said};

struct Givers {
    person: SaidBy,
    agent: SaidBy,
}

impl World {
    async fn givers(&self) -> Givers {
        let member = self.alice.member;
        let Via::Agent { token, .. } = self.agent().await.via else {
            panic!("it is an agent");
        };
        Givers {
            person: person(member),
            agent: agent(member, token),
        }
    }

    /// What the deletion of `one` says went with it: its orders, and who gave them.
    async fn went(&self, one: TransactionId) -> [String; 2] {
        let orders = said(&self.server, one, "transaction.delete", "orders").await;
        let by = said(&self.server, one, "transaction.delete", "orders_by").await;
        [orders.0, by.0]
    }
}

#[tokio::test]
async fn an_agents_orders_go_with_the_purchase_and_the_audit_log_says_so() {
    let world = world().await;
    let givers = world.givers().await;
    let (done, account) = world.first(&[STORE]).await;
    let one = world.purchases(account).await[0].id;
    give(&world.server, one, &[X], givers.agent).await;

    let preview = world.undo_preview(done.receipt.id).await;
    assert_eq!((preview.removed, preview.kept.len()), (1, 0));
    world.undo(done.receipt.id).await;

    assert_eq!(world.purchases(account).await.len(), 0);
    assert_eq!(world.went(one).await, [X, "agent"]);
}

#[tokio::test]
async fn a_persons_orders_keep_the_purchase() {
    // That it has none is a person's word too.
    for orders in [&[X][..], &[]] {
        let world = world().await;
        let givers = world.givers().await;
        let (done, account) = world.first(&[STORE]).await;
        let one = world.purchases(account).await[0].id;
        give(&world.server, one, orders, givers.person).await;

        assert_eq!(world.undo_preview(done.receipt.id).await.kept, [one]);
        assert_eq!(world.undo(done.receipt.id).await.kept, [one]);

        assert_eq!(list(&world.server, one).await, of("person", orders));

        // Then only a person deletes it by hand, and the audit log says what went.
        let agent = world.agent().await;
        let ledger = &world.server.ledger;
        let refused = ledger.delete_transaction(&agent, one).await;
        assert!(matches!(refused, Err(LedgerError::Conflict(..))));
        let deleted = ledger.delete_transaction(&world.alice, one).await;
        deleted.unwrap();
        let text = orders.first().copied().unwrap_or("none");
        assert_eq!(world.went(one).await, [text, "member"]);
        let sources = said(&world.server, one, "transaction.delete", "sources").await;
        assert_ne!(sources.0, "null", "it says which records went");
    }
}

/// Whether the order was the entered purchase's own or came with the line merged into it, and
/// whoever gave it.
#[tokio::test]
async fn a_purchase_given_back_keeps_its_orders() {
    for (whose, with_the_line) in [
        ("agent", false),
        ("agent", true),
        ("person", false),
        ("person", true),
    ] {
        let case = format!("{whose}, with the line: {with_the_line}");
        let world = world().await;
        let givers = world.givers().await;
        let by = match whose {
            "agent" => givers.agent,
            _ => givers.person,
        };
        let account = world.card(&[COFFEE]).await;
        let entered = world.enter(account, date(2026, 11, 29), -3_000).await;
        let done = world.land(&[STORE], account).await;
        let line = world.costing(account, 1_200).await[0].id;
        let first = if with_the_line { line } else { entered };
        give(&world.server, first, &[X], by).await;
        world.merge(entered, line).await;

        let preview = world.undo_preview(done.receipt.id).await;
        assert_eq!(preview.returned, [entered], "{case}");
        world.undo(done.receipt.id).await;

        assert_eq!(world.one(entered).await.amount_minor, -3_000, "{case}");
        let stays = list(&world.server, entered).await;
        assert_eq!(stays, of(whose, &[X]), "{case}");
    }
}

/// Orders aren't in the revision of a purchase, so the plan has them of its own.
#[tokio::test]
async fn a_preview_is_stale_once_an_order_changed() {
    // On the purchase that goes, and on the one that another file keeps.
    for minor in [1_200, 450] {
        for (had, then) in [
            (None, ("agent", &[X][..])),
            (Some(X), ("agent", &[Y][..])),
            (Some(X), ("agent", &[X, Y][..])),
            (Some(X), ("agent", &[][..])),
            (Some(X), ("person", &[X][..])),
            (Some(X), ("person", &[][..])),
        ] {
            let case = format!("{minor}: {had:?}, then {then:?}");
            let world = world().await;
            let givers = world.givers().await;
            let account = world.card(&[COFFEE]).await;
            let done = world.land(&[STORE, COFFEE], account).await;
            let one = world.costing(account, minor).await[0].id;
            if let Some(had) = had {
                give(&world.server, one, &[had], givers.agent).await;
            }
            let import = done.receipt.id;
            let plan = world.undo_preview(import).await.plan;
            assert_eq!(world.undo_preview(import).await.plan, plan, "{case}");
            let (whose, orders) = then;
            let by = match whose {
                "agent" => givers.agent,
                _ => givers.person,
            };
            give(&world.server, one, orders, by).await;
            let before = contents(&world).await;

            let stale = world.imports.undo(&world.alice, import, &plan).await;

            assert!(matches!(stale, Err(ImportError::PlanChanged)), "{case}");
            assert!(contents(&world).await == before, "{case}: it did something");
            world.undo(import).await;
        }
    }
}

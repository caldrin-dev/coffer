//! A bank's turn: it reports a payment, corrects one by cents or takes its own back. Each goes through
//! the sync, which alone knows a correction from another payment.

use super::super::super::reached::{Bank, fetches, lists, record};
use super::*;

/// The bank reports a payment of its own, says that it is of another amount, or takes it back.
const REPORTS: usize = 40;
const CORRECTS_ITS_OWN: usize = 41;
const TAKES_BACK: usize = 42;
/// It corrects one of the payments of the beginning, up or down.
pub(super) const CORRECTS: usize = 43;

/// The payments of the beginning that are the bank's: the name, day and amount of each.
pub(super) const OF_THE_BEGINNING: [(&str, Date, i64); 2] = [
    ("first-0", date(2026, 11, 6), 500),
    ("first-1", date(2026, 11, 7), 300),
];

pub(super) fn kinds() -> Vec<usize> {
    vec![REPORTS, REPORTS, CORRECTS_ITS_OWN, TAKES_BACK, CORRECTS]
}

/// The bank lists a payment, which is then filed as the rent.
pub(super) async fn lists_filed(
    rent: &Rent,
    bank: &Bank,
    (name, on, amount): (&str, Date, i64),
) -> TransactionId {
    let paid = lists(rent, bank, name, on, amount).await;
    let uri = format!("/api/v1/transactions/{paid}");
    let filed = json!({"splits": [{"category": rent.category, "minor_units": -amount}]});
    rent.world.admin_send(Method::PATCH, &uri, &filed).await;
    paid
}

impl Move {
    pub(super) fn is_a_banks(&self) -> bool {
        (REPORTS..=CORRECTS).contains(&self.kind)
    }

    /// What a bank that corrects a payment adds to it: a trifle, or enough to matter to a bill that is
    /// nearly paid.
    fn more(&self) -> i64 {
        [2, -2, 100, -100, -2][self.on]
    }
}

impl Household {
    pub(super) async fn banks_turn(&self, one: &Move) {
        let (rent, bank) = (&self.rent, &self.bank);
        // Each of its payments has a name and an amount of its own.
        let name = format!("theirs-{}", one.payment);
        let on = date(2026, 11, 12);
        let amount = [1_000, 700, 251][one.payment];
        match one.kind {
            REPORTS => fetches(rent, bank, vec![record(&name, on, amount)], &[]).await,
            CORRECTS_ITS_OWN => {
                let corrected = record(&name, on, amount + one.more());
                fetches(rent, bank, vec![corrected], &[]).await;
            }
            TAKES_BACK => fetches(rent, bank, Vec::new(), &[&name]).await,
            _ => {
                // The last of the three is no bank's.
                let (name, on, _) = OF_THE_BEGINNING[one.payment % 2];
                let (had, more) = (self.amount_of(name).await, one.more());
                // Something is left of it always.
                let more = if had + more > 0 { more } else { -more };
                let corrected = record(name, on, had + more);
                fetches(rent, bank, vec![corrected], &[]).await;
            }
        }
    }

    /// What the bank said last of its payment `name`, whatever transaction holds that since.
    async fn amount_of(&self, name: &str) -> i64 {
        let mut tx = self.rent.world.server.store.begin().await.unwrap();
        let held = tx.transactions_fed_by(self.bank.fed).await.unwrap();
        let mut records = held.iter().flat_map(|one| &one.sources);
        let record = records.find(|one| one.provider_txn_id == name);
        -record.unwrap().fields.amount_minor
    }
}

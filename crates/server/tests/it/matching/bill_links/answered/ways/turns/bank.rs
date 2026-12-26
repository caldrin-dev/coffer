//! A bank's turn: it reports a payment, corrects one by cents or takes its own back.

use super::super::super::reached::{fetches, record};
use super::*;

/// The bank reports a payment of its own, says that it is of 2 cents more, or takes it back.
const REPORTS: usize = 40;
const CORRECTS_ITS_OWN: usize = 41;
const TAKES_BACK: usize = 42;
/// It corrects one of the payments of the beginning, by 2 cents up or down.
pub(super) const CORRECTS: usize = 43;

pub(super) fn kinds() -> Vec<usize> {
    vec![REPORTS, REPORTS, CORRECTS_ITS_OWN, TAKES_BACK, CORRECTS]
}

impl Move {
    pub(super) fn is_a_banks(&self) -> bool {
        (REPORTS..=CORRECTS).contains(&self.kind)
    }
}

impl Household {
    pub(super) async fn banks_turn(&self, one: &Move) {
        let (rent, bank) = (&self.rent, &self.bank);
        // Each of its payments has a name and an amount of its own.
        let name = format!("theirs-{}", one.payment);
        let on = "2026-11-12".parse().unwrap();
        let amount = [1_000, 700, 251][one.payment];
        match one.kind {
            REPORTS => fetches(rent, bank, vec![record(&name, on, amount)], &[]).await,
            CORRECTS_ITS_OWN => {
                fetches(rent, bank, vec![record(&name, on, amount + 2)], &[]).await;
            }
            TAKES_BACK => fetches(rent, bank, Vec::new(), &[&name]).await,
            _ => {
                // The last of the three is no bank's.
                let payment = self.payments[one.payment % 2];
                let store = &rent.world.server.store;
                if let Ok(paid) = store.get_transaction(payment).await {
                    let by = [-2, 2][one.on % 2];
                    rent.becomes(payment, paid.amount_minor + by).await;
                }
            }
        }
    }
}

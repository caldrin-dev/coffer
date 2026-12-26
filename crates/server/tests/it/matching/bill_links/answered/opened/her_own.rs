//! Alice linked a payment to the rent herself and said that it was all of it. Whether it is a part of
//! the bill, just its amount or more, no agent opens the bill through that payment.

use super::*;

/// What an agent may do to the payment itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Goes(Way),
    /// It says that the payment isn't the rent's.
    TakesOff,
}

const REACHES: [Reach; 4] = [
    Reach::Goes(Way::LinksATransfer),
    Reach::Goes(Way::Merges),
    Reach::Goes(Way::Deletes),
    Reach::TakesOff,
];

impl Closed {
    /// The rent of November, which `amount` paid as somebody said, with "that was all of it".
    async fn by_a_link(amount: i64, reach: Reach, by_member: bool) -> Self {
        let rent = rent().await;
        let savings = rent.world.funded("Savings", 1_000).await;
        let clothes = rent.world.expense("Clothes").await;
        let paid = if reach == Reach::Goes(Way::Merges) {
            let day = date(2026, 11, 8);
            rent.insert(rent.checking, day, -amount, "Purchase").await
        } else {
            rent.type_in("2026-11-08", amount).await
        };
        let mut whole = paid_by(NOVEMBER, paid);
        whole["answers"] = answer(NOVEMBER, "paid_in_full")["answers"].clone();
        let by = if by_member {
            rent.world.alice
        } else {
            rent.agent().await
        };
        rent.says(&by, whole).await.unwrap();
        assert_eq!(rent.status(NOVEMBER).await, "paid");
        Self {
            rent,
            savings,
            clothes,
            later: paid,
        }
    }

    async fn reach(&self, reach: Reach) -> (StatusCode, Value) {
        match reach {
            Reach::Goes(way) => self.go(way).await,
            Reach::TakesOff => {
                let uri = format!(
                    "/api/v1/plan-items/{}/bills",
                    self.rent.item.as_str().unwrap()
                );
                let body = json!({"revision": self.rent.revision().await,
                                  "not_paid_by": [self.later]});
                self.agent_sends(Method::PUT, &uri, &body).await
            }
        }
    }
}

/// Each of them opens the bill where only an agent said the same, so each is a way to open it. But a
/// merge into a payment of less is refused to anybody, whoever linked the one that goes.
#[tokio::test]
async fn no_agent_opens_a_bill_through_the_payment_a_member_said_was_all_of_it() {
    for amount in [920, 1_000, 1_100] {
        for reach in REACHES {
            let case = format!("{amount}, {reach:?}");
            let hers = Closed::by_a_link(amount, reach, true).await;
            let done = hers.reach(reach).await;
            assert_eq!(hers.rent.status(NOVEMBER).await, "paid", "{case}");
            let code = match reach {
                Reach::Goes(Way::Merges) => "merge_conflict",
                // Her link alone is in the way of that, whatever the bill is.
                Reach::Goes(Way::Deletes) => "conflict",
                Reach::Goes(_) | Reach::TakesOff => "answered_by_member",
            };
            assert_eq!(done.0, 409, "{case}");
            assert_eq!(done.1["code"], code, "{case}");
            if code == "merge_conflict" {
                continue;
            }

            let theirs = Closed::by_a_link(amount, reach, false).await;
            assert!(theirs.reach(reach).await.0.is_success(), "{case}");
            assert_eq!(theirs.rent.status(NOVEMBER).await, "open", "{case}");
        }
    }
}

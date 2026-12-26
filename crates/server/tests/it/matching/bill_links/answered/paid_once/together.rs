//! Several things said in one request (bill matching design §6): the bills are left as each answer
//! says, whatever else the request says, or nothing is written. The member asks with the phone app's
//! token and the agent with its own, and what became of the bills is read as anybody reads it.

mod whole;

use coffer_domain::identity::AppLabel;
use coffer_server::secrets::{SecretToken, TokenKind, mint};
use coffer_store::NewAppSession;
use jiff::SignedDuration;
use secrecy::ExposeSecret as _;

use super::*;

/// The rent of a week, from 5 November on.
const WEEKS: [&str; 3] = [NOVEMBER, "2026-11-12", "2026-11-19"];

impl Rent {
    /// Alice's phone.
    async fn phone(&self) -> SecretToken {
        let server = &self.world.server;
        let now = server.clock.now();
        let token = mint(TokenKind::App);
        let hash = server.key.hash(TokenKind::App, token.expose_secret());
        let mut tx = server.store.begin().await.unwrap();
        let new = NewAppSession {
            member: self.world.alice.member,
            label: AppLabel::parse("phone").unwrap(),
            created_at: now,
            waits_until: now.checked_add(SignedDuration::from_mins(1)).unwrap(),
        };
        let session = tx.insert_app_session(new).await.unwrap();
        tx.start_app_session(session, hash, now).await.unwrap();
        tx.commit().await.unwrap();
        token
    }

    /// What the holder of `token` reads of the item.
    async fn list_read_by(&self, token: &SecretToken) -> Value {
        let uri = format!(
            "/api/v1/bills?limit=200&item={}",
            self.item.as_str().unwrap()
        );
        let (status, text) = self.world.send(Method::GET, &uri, token, None).await;
        assert_eq!(status, 200);
        serde_json::from_str(&text).unwrap()
    }

    /// What the holder of `token` is answered, having read the bills.
    async fn sends(&self, token: &SecretToken, mut body: Value) -> (StatusCode, Value) {
        body["revision"] = self.list_read_by(token).await["plan_items"][0]["revision"].clone();
        let uri = self.uri();
        let sent = self.world.send(Method::PUT, &uri, token, Some(&body));
        let (status, text) = sent.await;
        (status, serde_json::from_str(&text).unwrap())
    }

    /// The bill of `on` as anybody reads it.
    async fn bill_on(&self, on: &str) -> Value {
        bill_of(&self.list_read_by(&self.world.admin).await, on).clone()
    }
}

fn bill_of<'a>(read: &'a Value, on: &str) -> &'a Value {
    let mut bills = read["items"].as_array().unwrap().iter();
    bills.find(|one| one["due_on"] == on).unwrap()
}

/// `body` with what `more` says too.
fn with(mut body: Value, more: Value) -> Value {
    let Value::Object(more) = more else {
        panic!("a request is an object")
    };
    for (field, said) in more {
        body[field] = said;
    }
    body
}

/// Nothing is written, and the refusal says why.
async fn is_refused(rent: &Rent, token: &SecretToken, body: Value, says: &str) {
    let before = (rent.list_read_by(token).await, rent.stored().await);
    let (status, problem) = rent.sends(token, body).await;
    assert_eq!(status, 409);
    assert_eq!(problem["code"], "conflict");
    assert!(problem["detail"].as_str().unwrap().contains(says), "{says}");
    let after = (rent.list_read_by(token).await, rent.stored().await);
    assert!(after == before, "something was written");
}

/// Alice says that the rent is still owed, and an agent links all of it. The payment turns out to be
/// a transfer, so the rent is owed after all, and an agent's pause would free what is held for it.
#[tokio::test]
async fn no_agent_pauses_a_bill_still_owed_whose_payment_counts_no_more() {
    let rent = rent().await;
    let phone = rent.phone().await;
    let owed = rent.sends(&phone, answer(NOVEMBER, "still_owed")).await;
    assert_eq!(owed.0, 200);
    let paid = rent.pays_clothes("2026-11-06", 1_000).await;
    assert_eq!(rent.asks(paid_by(NOVEMBER, paid)).await.0, 200);
    let savings = rent.world.funded("Savings", 1_000).await;
    let mark = rent.mark_transfer(paid, savings, 1_000).await;
    assert_eq!(rent.bill_on(NOVEMBER).await["state"], "open");
    let before = rent.forecast().await;

    let pause = json!({"active": false});

    let sent = rent.item_send(Method::PATCH, "", Some(&pause)).await;

    assert_eq!(sent.0, 409);
    assert_eq!(sent.1["code"], "answered_by_member");
    assert_eq!(rent.forecast().await, before);
    assert_eq!(rent.bill_on(NOVEMBER).await["state"], "open");
    // Once it counts again the bill is paid, and a pause frees nothing.
    rent.clear(paid, mark).await;
    let sent = rent.item_send(Method::PATCH, "", Some(&pause)).await;
    assert_eq!(sent.0, 200);
}

/// 600 and 400 closed the bill. The 600 aren't the rent's and it is still owed: all 1,000 are.
#[tokio::test]
async fn still_owed_opens_all_of_a_bill_beside_a_payment_refused() {
    for by_member in [false, true] {
        let rent = rent().await;
        rent.confirm_name().await;
        let most = rent.pay("2026-11-06", 600).await;
        rent.pay("2026-11-07", 400).await;
        let phone = rent.phone().await;
        let token = if by_member { &phone } else { &rent.world.admin };
        let body = with(
            answer(NOVEMBER, "still_owed"),
            json!({"not_paid_by": [most]}),
        );

        let (status, said) = rent.sends(token, body).await;

        assert_eq!(status, 200);
        let bill = rent.bill_on(NOVEMBER).await;
        assert_eq!(said["bills"][0], bill);
        assert_eq!(bill["left"]["minor_units"], 1_000);
        assert_eq!(bill["payments"], json!([]));
        assert_eq!(bill["held"], true);
    }
}

/// An agent said that 800 were all of it. Alice says that they aren't the rent's, and that it was
/// all of it: of nothing.
#[tokio::test]
async fn nothing_can_be_all_of_a_bill() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 800).await;
    let all = with(answer(NOVEMBER, "paid_in_full"), paid_by(NOVEMBER, paid));
    assert_eq!(rent.sends(&rent.world.admin, all).await.0, 200);
    let phone = rent.phone().await;

    let body = with(
        answer(NOVEMBER, "paid_in_full"),
        json!({"not_paid_by": [paid]}),
    );
    is_refused(&rent, &phone, body, "no payment counts").await;
}

/// "Still owed" takes a payment off, and the same request says that another one that coffer finds by
/// itself may pay again: the bill would be paid as soon as it is said to be owed.
#[tokio::test]
async fn a_bill_said_to_be_owed_is_never_paid_by_the_same_request() {
    let rent = rent().await;
    let paid = rent.pay("2026-11-06", 1_000).await;
    let refused = rent.sends(&rent.world.admin, json!({"not_paid_by": [paid]}));
    assert_eq!(refused.await.0, 200);

    let body = with(
        answer(NOVEMBER, "still_owed"),
        json!({"may_pay_again": [paid]}),
    );
    is_refused(&rent, &rent.world.admin, body, &paid.to_string()).await;

    // Nor by another payment that waited for its place.
    let again = rent.sends(&rent.world.admin, json!({"may_pay_again": [paid]}));
    assert_eq!(again.await.0, 200);
    let second = rent.pay("2026-11-07", 1_000).await;
    let owed = answer(NOVEMBER, "still_owed");
    let waited = second.to_string();
    is_refused(&rent, &rent.world.admin, owed.clone(), &waited).await;
    let neither = with(owed, json!({"not_paid_by": [second]}));
    assert_eq!(rent.sends(&rent.world.admin, neither).await.0, 200);
    assert_eq!(rent.bill_on(NOVEMBER).await["left"]["minor_units"], 1_000);
}

/// coffer had 600 and 400 pay the bill by name, and it was marked approximate since. Whoever
/// confirms the 600 makes them theirs, and the 400 stay, also beside a word on another bill.
#[tokio::test]
async fn confirming_coffers_link_leaves_the_others_of_the_bill() {
    for by_member in [false, true] {
        let rent = rent().await;
        rent.confirm_name().await;
        let most = rent.pay("2026-11-06", 600).await;
        rent.pay("2026-11-07", 400).await;
        rent.is_approximate(true).await;
        let before = rent.bill_on(NOVEMBER).await;
        let phone = rent.phone().await;
        let (token, basis) = if by_member {
            (&phone, "member")
        } else {
            (&rent.world.admin, "agent")
        };

        assert_eq!(rent.sends(token, paid_by(NOVEMBER, most)).await.0, 200);

        let mut expected = before.clone();
        let bill = rent.bill_on(NOVEMBER).await;
        for (had, has) in expected["payments"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip(bill["payments"].as_array().unwrap())
        {
            if had["transaction"] == json!(most) {
                assert_eq!(has["basis"], basis);
                had["basis"] = has["basis"].clone();
                had["linked_by"] = has["linked_by"].clone();
            }
        }
        assert_eq!(bill, expected, "only whose it is");
    }
}

/// What an agent sends is refused because a member's word is in the way, and nothing is written.
async fn is_the_members(rent: &Rent, body: Value, case: &str) {
    let agent = &rent.world.admin;
    let before = (rent.list_read_by(agent).await, rent.stored().await);
    let (status, problem) = rent.sends(agent, body).await;
    assert_eq!(status, 409, "{case}");
    assert_eq!(problem["code"], "answered_by_member", "{case}");
    let after = (rent.list_read_by(agent).await, rent.stored().await);
    assert!(after == before, "{case}: something was written");
}

/// An agent refused the 800 of the bill. Alice says at once that they may pay again and that they
/// were all of it: the link that coffer then makes is hers.
#[tokio::test]
async fn a_payment_matched_as_a_member_says_all_of_it_is_the_members() {
    let rent = rent().await;
    rent.confirm_name().await;
    let paid = rent.pay("2026-11-06", 800).await;
    let refuses = json!({"not_paid_by": [paid]});
    let sent = rent.sends(&rent.world.admin, refuses.clone()).await;
    assert_eq!(sent.0, 200);
    let phone = rent.phone().await;

    let body = with(
        answer(NOVEMBER, "paid_in_full"),
        json!({"may_pay_again": [paid]}),
    );
    let (status, said) = rent.sends(&phone, body).await;

    assert_eq!(status, 200);
    assert_eq!(said["bills"][0], rent.bill_on(NOVEMBER).await);
    assert_eq!(rent.links().await, one(NOVEMBER, 800, "member"));
    is_the_members(&rent, refuses, "refused").await;
    assert_eq!(rent.bill_on(NOVEMBER).await["state"], "paid");
}

/// Alice said that 800 were all of it, and they turn out to be a transfer. coffer links 900 by
/// itself, which closes the bill by her word. No agent opens it by taking the 900 off, for this item
/// or another. The link stays coffer's: it goes by itself if the 800 count again.
#[tokio::test]
async fn no_agent_opens_a_members_bill_that_coffer_found_a_payment_for() {
    let mut rent = rent().await;
    rent.confirm_name().await;
    let first = rent.pay("2026-11-06", 800).await;
    let phone = rent.phone().await;
    let all = rent.sends(&phone, answer(NOVEMBER, "paid_in_full")).await;
    assert_eq!(all.0, 200);
    let savings = rent.world.funded("Savings", 1_000).await;
    rent.mark_transfer(first, savings, 800).await;
    assert_eq!(rent.bill_on(NOVEMBER).await["state"], "open");
    let second = rent.pay("2026-11-08", 900).await;
    assert_eq!(rent.payments_on(NOVEMBER).await, [(second, 900)]);
    assert_eq!(rent.bill_on(NOVEMBER).await["state"], "paid");
    assert_eq!(rent.bill_on(NOVEMBER).await["payments"][0]["basis"], "name");

    let refuses = json!({"not_paid_by": [second]});
    is_the_members(&rent, refuses.clone(), "refused").await;
    is_the_members(&rent, paid_by(DECEMBER, second), "another date").await;
    let storage = outflow("Storage", 900, rent.category, &monthly(NOVEMBER));
    let storage = rent.world.item(&storage).await;
    let own = std::mem::replace(&mut rent.item, storage);
    is_the_members(&rent, paid_by(NOVEMBER, second), "another item").await;
    rent.item = own;

    // An agent that made the link its own first can't either, and Alice can.
    let confirmed = rent.sends(&rent.world.admin, paid_by(NOVEMBER, second));
    assert_eq!(confirmed.await.0, 200);
    is_the_members(&rent, refuses.clone(), "its own").await;
    assert_eq!(rent.sends(&phone, refuses).await.0, 200);
    assert_eq!(rent.bill_on(NOVEMBER).await["state"], "open");
}

/// An agent linked 800, which closed the bill while it was approximate, and the bank made it 600
/// since. Nobody confirms 800 any more, and whoever is told so and sends 600 leaves the bill paid.
#[tokio::test]
async fn a_payment_is_confirmed_for_what_it_pays_now() {
    let rent = rent().await;
    rent.is_approximate(true).await;
    let payment = rent.pays_at_a_bank("2026-11-06", 800, "Purchase").await;
    let paid = payment.paid;
    let linked = rent.sends(&rent.world.admin, paid_by(NOVEMBER, paid));
    assert_eq!(linked.await.0, 200);
    rent.is_approximate(false).await;
    rent.bank_corrects(&payment, 600).await;
    assert_eq!(rent.payments_on(NOVEMBER).await, [(paid, 600)]);
    let phone = rent.phone().await;

    let confirms = part(NOVEMBER, paid, 800);
    for token in [&phone, &rent.world.admin] {
        is_refused(&rent, token, confirms.clone(), "pays 600 minor units").await;
    }

    let now = part(NOVEMBER, paid, 600);
    assert_eq!(rent.sends(&phone, now).await.0, 200);
    assert_eq!(rent.links().await, one(NOVEMBER, 600, "member"));
    assert_eq!(rent.bill_on(NOVEMBER).await["state"], "paid");
}

/// Seven payments may be the bill's. The refusal names five and counts the others.
#[tokio::test]
async fn a_bill_paid_another_way_is_refused_with_how_many_payments_may_be_its_own() {
    let rent = rent().await;
    for day in 6..13 {
        rent.pay(&format!("2026-11-{day:02}"), 900 + day).await;
    }

    let body = answer(NOVEMBER, "paid_another_way");
    is_refused(&rent, &rent.world.admin, body, "and 2 others").await;
}

/// One request: what it says of three weeks' bills and of five payments.
#[derive(Debug, Clone)]
struct Request {
    by_agent: bool,
    answers: [Option<&'static str>; 3],
    payments: [OfPayment; 5],
}

#[derive(Debug, Clone)]
enum OfPayment {
    Nothing,
    Refused,
    MayPayAgain,
    /// Of which week's bill, and how much if that is said.
    Paid(Vec<(usize, Option<i64>)>),
}

/// A turn of somebody, or of what coffer reads elsewhere.
#[derive(Debug, Clone)]
enum Turn {
    Asks(Request),
    TakesBack(bool, usize),
    Settles(bool),
    IsApproximate(bool),
    /// The payment of that place becomes a transfer, or is one no more.
    Moves(usize),
}

const PAYMENTS: [(&str, i64); 5] = [
    ("2026-11-06", 600),
    ("2026-11-07", 400),
    ("2026-11-08", 1_000),
    ("2026-11-09", 300),
    ("2026-11-13", 1_000),
];

fn requests() -> impl Strategy<Value = Request> {
    let said = proptest::sample::select(vec![
        "paid_in_full",
        "paid_another_way",
        "skipped",
        "still_owed",
    ]);
    let answers = proptest::array::uniform3(proptest::option::weighted(0.4, said));
    let part = proptest::option::weighted(0.4, proptest::sample::select(vec![100, 300, 400, 700]));
    let links = proptest::collection::btree_map(0..3_usize, part, 1..3);
    let of = prop_oneof![
        5 => Just(OfPayment::Nothing),
        2 => Just(OfPayment::Refused),
        1 => Just(OfPayment::MayPayAgain),
        2 => links.prop_map(|links| OfPayment::Paid(links.into_iter().collect())),
    ];
    let payments = proptest::array::uniform5(of);
    (any::<bool>(), answers, payments).prop_map(|(by_agent, answers, payments)| Request {
        by_agent,
        answers,
        payments,
    })
}

fn some_turns() -> impl Strategy<Value = Vec<Turn>> {
    let one = prop_oneof![
        8 => requests().prop_map(Turn::Asks),
        1 => (any::<bool>(), 0..3_usize).prop_map(|(by, on)| Turn::TakesBack(by, on)),
        1 => any::<bool>().prop_map(Turn::Settles),
        1 => any::<bool>().prop_map(Turn::IsApproximate),
        1 => (0..5_usize).prop_map(Turn::Moves),
    ];
    proptest::collection::vec(one, 1..9)
}

impl Request {
    fn body(&self, payments: &[TransactionId]) -> Value {
        let answers = WEEKS.iter().zip(&self.answers);
        let answers =
            answers.filter_map(|(on, said)| Some(json!({"due_on": on, "said": (*said)?})));
        let mut body = json!({"answers": answers.collect::<Vec<_>>()});
        let mut fields: [Vec<Value>; 3] = Default::default();
        for (id, of) in payments.iter().zip(&self.payments) {
            match of {
                OfPayment::Nothing => {}
                OfPayment::Refused => fields[0].push(json!(id)),
                OfPayment::MayPayAgain => fields[1].push(json!(id)),
                OfPayment::Paid(bills) => fields[2].extend(bills.iter().map(|(week, paid)| {
                    json!({"due_on": WEEKS[*week], "transaction": id, "minor_units": paid})
                })),
            }
        }
        let names = ["not_paid_by", "may_pay_again", "paid_by"];
        for (name, said) in names.into_iter().zip(fields) {
            body[name] = json!(said);
        }
        body
    }
}

fn minor(amount: &Value) -> i64 {
    amount["minor_units"].as_i64().unwrap()
}

/// What payments paid of a bill, and whether that closes it without anybody's word.
fn paid_of(bill: &Value) -> (i64, bool) {
    let payments = bill["payments"].as_array().unwrap();
    let paid = payments.iter().map(minor).sum();
    let closes = payments.iter().any(|one| one["closes"] == true) || bill["approximate"] == true;
    (paid, paid > 0 && closes || paid >= minor(&bill["amount"]))
}

/// Whether "all of it" beside the payments that `body` names of the bill was true already: they pay
/// it whole with what else people and agents linked, and nothing that coffer linked itself, be it a
/// member's since. `before` was the same bill until then.
fn was_true_already(body: &Value, bill: &Value, before: &Value) -> bool {
    let links = body["paid_by"].as_array().unwrap().iter();
    let named = links.filter(|one| one["due_on"] == bill["due_on"]);
    let named: Vec<&Value> = named.map(|one| &one["transaction"]).collect();
    let is_by_hand = |one: &Value| one["basis"] == "member" || one["basis"] == "agent";
    let was_coffers = |payment: &Value| {
        let mut had = before["payments"].as_array().unwrap().iter();
        had.any(|one| one["transaction"] == *payment && !is_by_hand(one))
    };
    let mut payments = bill["payments"].as_array().unwrap().iter();
    let all_by_hand = payments.all(|one| {
        let payment = &one["transaction"];
        named.contains(&payment) || is_by_hand(one) && !was_coffers(payment)
    });
    !named.is_empty() && paid_of(bill).1 && all_by_hand
}

/// Whether the bill is as its answer in `body` says, and `before` was the same bill until then.
fn is_as_said(said: &str, by_agent: bool, body: &Value, [bill, before]: [&Value; 2]) -> bool {
    let (paid, is_paid) = paid_of(bill);
    let state = bill["state"].as_str().unwrap();
    let is_answer = bill["answer"]["said"] == said;
    let is_true = said == "paid_in_full" && was_true_already(body, bill, before);
    // An agent's isn't kept then, and a member's always is.
    let needs_none = by_agent && is_true && bill["answer"].is_null();
    let is_repeated = before["answer"]["said"] == said;
    (is_answer || needs_none)
        && match said {
            "paid_in_full" => state == "paid" && paid > 0 && (!is_paid || is_repeated || is_true),
            "paid_another_way" => state == "paid" && !is_paid,
            "skipped" => state == "skipped",
            _ => {
                let (had, was_paid) = paid_of(before);
                let was_all = had > 0 && before["answer"]["said"] == "paid_in_full";
                let is_open = ["open", "to_come"].contains(&state) && bill["held"] == true;
                is_open && (paid == 0 || !(was_paid || was_all))
            }
        }
}

/// The payments by hand of a bill, if they are more than it asks together.
fn too_much(bill: &Value) -> Option<Vec<String>> {
    let payments = bill["payments"].as_array().unwrap().iter();
    let by_hand = payments.filter(|one| ["member", "agent"].iter().any(|by| one["basis"] == *by));
    let by_hand: Vec<&Value> = by_hand.collect();
    let paid: i64 = by_hand.iter().copied().map(minor).sum();
    let is_more = paid > minor(&bill["amount"]) || bill["approximate"] == true;
    let mut ids: Vec<String> = by_hand
        .iter()
        .map(|one| one["transaction"].to_string())
        .collect();
    ids.sort();
    (is_more && by_hand.len() > 1).then_some(ids)
}

async fn each_request_holds_or_is_refused(turns: Vec<Turn>) {
    let rent = rent().await;
    rent.confirm_name().await;
    let weekly = json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": NOVEMBER});
    rent.change(&json!({"schedule": weekly})).await;
    let savings = rent.world.funded("Savings", 100_000).await;
    let mut payments = Vec::new();
    for (at, (on, paid)) in PAYMENTS.into_iter().enumerate() {
        payments.push(if at < 3 {
            rent.pay(on, paid).await
        } else {
            rent.pays_clothes(on, paid).await
        });
    }
    let mut moved: BTreeMap<usize, super::super::super::marked::Mark> = BTreeMap::new();
    let phone = rent.phone().await;
    for turn in turns {
        rent.world
            .server
            .clock
            .advance(SignedDuration::from_secs(1));
        let before = rent.list_read_by(&rent.world.admin).await;
        let token = |by_agent| if by_agent { &rent.world.admin } else { &phone };
        match turn {
            Turn::Asks(request) => {
                let body = request.body(&payments);
                let sent = rent.sends(token(request.by_agent), body.clone()).await;
                let after = rent.list_read_by(&rent.world.admin).await;
                if sent.0 != 200 {
                    assert!([409, 422].contains(&sent.0.as_u16()), "an unknown refusal");
                    assert!(after == before, "a refused request wrote something");
                    continue;
                }
                for (on, said) in WEEKS.iter().zip(request.answers) {
                    let Some(said) = said else { continue };
                    let bills = [bill_of(&after, on), bill_of(&before, on)];
                    let holds = is_as_said(said, request.by_agent, &body, bills);
                    assert!(holds, "not {said} on {on}");
                }
                for link in body["paid_by"].as_array().unwrap() {
                    let bill = bill_of(&after, link["due_on"].as_str().unwrap());
                    let mut paid = bill["payments"].as_array().unwrap().iter();
                    let sent = &link["minor_units"];
                    let is_there = paid.any(|one| {
                        let is_same = sent.is_null() || one["minor_units"] == *sent;
                        one["transaction"] == link["transaction"] && is_same
                    });
                    assert!(is_there, "a payment said to pay a bill doesn't");
                }
                for bill in after["items"].as_array().unwrap() {
                    let was = bill_of(&before, bill["due_on"].as_str().unwrap());
                    let is_new = too_much(bill).is_some_and(|more| too_much(was) != Some(more));
                    assert!(!is_new, "a bill is paid more than it asks");
                }
            }
            Turn::TakesBack(by_agent, week) => {
                let uri = format!("{}/{}", rent.uri(), WEEKS[week]);
                let sent = rent.world.send(Method::DELETE, &uri, token(by_agent), None);
                sent.await;
            }
            Turn::Settles(by_agent) => {
                let uri = format!(
                    "/api/v1/plan-items/{}{SETTLED}",
                    rent.item.as_str().unwrap()
                );
                let paid = json!({"kind": "paid"});
                let sent = rent
                    .world
                    .send(Method::PUT, &uri, token(by_agent), Some(&paid));
                sent.await;
            }
            // What a member said may be in the way.
            Turn::IsApproximate(is) => {
                rent.marks(is).await;
            }
            Turn::Moves(at) => {
                if let Some(mark) = moved.remove(&at) {
                    rent.clear(payments[at], mark).await;
                } else {
                    let mark = rent.mark_transfer(payments[at], savings, PAYMENTS[at].1);
                    moved.insert(at, mark.await);
                }
            }
        }
        let after = rent.list_read_by(&rent.world.admin).await;
        for (id, (_, whole)) in payments.iter().zip(PAYMENTS) {
            let bills = after["items"].as_array().unwrap().iter();
            let paid = bills.flat_map(|bill| bill["payments"].as_array().unwrap());
            let paid = paid.filter(|one| one["transaction"] == json!(id));
            assert!(paid.map(minor).sum::<i64>() <= whole, "more than a payment");
        }
    }
}

proptest! {
    #![proptest_config(Config::with_cases(16))]

    /// Whatever a request says at once, each bill it answers is as it says and each payment pays
    /// what it says, and no bill is paid twice by hand. Else nothing of it is written.
    #[test]
    fn a_request_holds_whole_or_not_at_all(turns in some_turns()) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(each_request_holds_or_is_refused(turns));
    }
}

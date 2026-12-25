//! From which day a word holds, and what a new one does to those there are (autopay design §3.1,
//! §3.4). The design's March is November here, and its April December.

use coffer_domain::identity::Role;
use coffer_domain::time::IanaZone;
use coffer_server::auth::Check;
use tokio::time::timeout;

use super::*;
use crate::write_line::{SOON, writers_in_line};
use By::{Agent, Alice};
use Then::{Nothing, Refused, Written};

const TENTH: &str = "2026-11-10";
const MIDDLE: &str = "2026-11-15";
const MIDDLE_OF_NEXT: &str = "2026-12-15";
/// The bills that each row reads: two before the middle of the month, one after it and one of the
/// next month.
const READ: [&str; 4] = [FIRST, SECOND, THIRD, "2026-12-03"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Alice,
    Agent,
}

/// What pays, or for autopay `true`, `false` and `null` said on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Colour {
    Blue,
    Green,
    Red,
    Unknown,
}

type Word = (By, Option<Colour>, &'static str);

/// What becomes of the word said last.
enum Then {
    /// An agent is refused it, for the member's word of this day.
    Refused(&'static str),
    Nothing,
    Written,
}

struct Row {
    case: &'static str,
    had: &'static [Word],
    said: Word,
    then: Then,
    /// What each bill of [`READ`] reads then.
    reads: [Option<Colour>; 4],
    /// Whose the word of today is, if there is one, and each that waits.
    whose: &'static [By],
}

const BLUE: Option<Colour> = Some(Colour::Blue);
const GREEN: Option<Colour> = Some(Colour::Green);
const RED: Option<Colour> = Some(Colour::Red);
const UNKNOWN: Option<Colour> = Some(Colour::Unknown);
const NOT_KNOWN: Option<Colour> = None;

const HERS: &[Word] = &[(Alice, BLUE, THIS_MONTH), (Alice, GREEN, NEXT_MONTH)];
const HERS_NEXT: &[Word] = &[(Alice, GREEN, NEXT_MONTH)];
const THEIRS: &[Word] = &[(Agent, BLUE, THIS_MONTH), (Agent, GREEN, NEXT_MONTH)];
const NO_MORE: &[Word] = &[(Agent, BLUE, THIS_MONTH), (Alice, UNKNOWN, MIDDLE)];

const ONLY_NEXT: [Option<Colour>; 4] = [NOT_KNOWN, NOT_KNOWN, NOT_KNOWN, GREEN];
const NOBODY_SAID: [Option<Colour>; 4] = [NOT_KNOWN; 4];

fn row(
    case: &'static str,
    (had, said): (&'static [Word], Word),
    then: Then,
    (reads, whose): ([Option<Colour>; 4], &'static [By]),
) -> Row {
    Row {
        case,
        had,
        said,
        then,
        reads,
        whose,
    }
}

/// The table of the design.
fn table() -> Vec<Row> {
    let next = (ONLY_NEXT, &[Alice][..]);
    let no_more = ([BLUE, BLUE, NOT_KNOWN, NOT_KNOWN], &[Alice][..]);
    vec![
        row(
            "her Blue again",
            (HERS, (Alice, BLUE, THIS_MONTH)),
            Nothing,
            ([BLUE, BLUE, BLUE, GREEN], &[Alice, Alice]),
        ),
        row(
            "a waiting change is cancelled",
            (HERS, (Alice, BLUE, NEXT_MONTH)),
            Written,
            ([BLUE; 4], &[Alice, Alice]),
        ),
        row(
            "hers between her two",
            (HERS, (Alice, RED, TENTH)),
            Written,
            ([BLUE, RED, RED, GREEN], &[Alice, Alice]),
        ),
        row(
            "an agent's Blue in place of hers",
            (HERS_NEXT, (Agent, BLUE, NEXT_MONTH)),
            Refused(NEXT_MONTH),
            next,
        ),
        row(
            "an agent's not known in place of hers",
            (HERS_NEXT, (Agent, UNKNOWN, NEXT_MONTH)),
            Refused(NEXT_MONTH),
            next,
        ),
        row(
            "an agent's Blue after hers",
            (HERS_NEXT, (Agent, BLUE, MIDDLE_OF_NEXT)),
            Refused(NEXT_MONTH),
            next,
        ),
        row(
            "an agent's not known after hers",
            (HERS_NEXT, (Agent, UNKNOWN, MIDDLE_OF_NEXT)),
            Refused(NEXT_MONTH),
            next,
        ),
        row(
            "an agent repeats hers",
            (HERS_NEXT, (Agent, GREEN, NEXT_MONTH)),
            Nothing,
            next,
        ),
        row(
            "an agent repeats hers later",
            (HERS_NEXT, (Agent, GREEN, MIDDLE_OF_NEXT)),
            Nothing,
            next,
        ),
        row(
            "an agent's before hers",
            (HERS_NEXT, (Agent, BLUE, THIS_MONTH)),
            Written,
            ([BLUE, BLUE, BLUE, GREEN], &[Agent, Alice]),
        ),
        row(
            "an agent's in place of an agent's",
            (THEIRS, (Agent, RED, THIS_MONTH)),
            Written,
            ([RED, RED, RED, GREEN], &[Agent, Agent]),
        ),
        row(
            "she repeats an agent's",
            (THEIRS, (Alice, BLUE, THIS_MONTH)),
            Written,
            ([BLUE; 4], &[Alice]),
        ),
        row(
            "she says it isn't known",
            (&NO_MORE[..1], NO_MORE[1]),
            Written,
            no_more,
        ),
        row(
            "an agent's after her not known",
            (NO_MORE, (Agent, GREEN, NEXT_MONTH)),
            Refused(MIDDLE),
            no_more,
        ),
        row(
            "an agent says it isn't known and nobody spoke",
            (&[], (Agent, UNKNOWN, THIS_MONTH)),
            Nothing,
            (NOBODY_SAID, &[]),
        ),
        row(
            "she says so and nobody spoke",
            (&[], (Alice, UNKNOWN, THIS_MONTH)),
            Written,
            (NOBODY_SAID, &[Alice]),
        ),
    ]
}

/// A rent whose card may change, and one fact of it.
struct Told {
    rent: Rent,
    fact: &'static str,
    green: AccountId,
}

impl Told {
    async fn new(fact: &'static str) -> Self {
        let rent = Rent::weekly().await;
        let green = rent.world.funded("Green card", 0).await;
        Self { rent, fact, green }
    }

    /// `colour` as it is sent.
    fn value(&self, colour: Option<Colour>) -> Value {
        let is_card = self.fact == "paid_from";
        match colour {
            Some(Colour::Blue) if is_card => json!({"account": self.rent.checking}),
            Some(Colour::Green) if is_card => json!({"account": self.green}),
            Some(Colour::Red) if is_card => other("Red card"),
            Some(Colour::Blue) => json!(true),
            Some(Colour::Green) => json!(false),
            Some(Colour::Red | Colour::Unknown) | None => Value::Null,
        }
    }

    async fn tell(&self, (by, colour, from): Word) -> (StatusCode, Value) {
        let body = how(json!({self.fact: self.value(colour), "from": from}));
        match by {
            Agent => self.rent.agent_tells(body).await,
            Alice => {
                self.rent.alice_tells(body).await;
                (StatusCode::OK, Value::Null)
            }
        }
    }

    /// What each bill of [`READ`] reads, an account by its id alone.
    async fn reads(&self) -> Vec<Value> {
        let shown = self.rent.shown().await;
        let bills = shown["bills"].as_array().unwrap();
        let read = |on: &&str| {
            let bill = bills.iter().find(|one| one["due_on"] == **on).unwrap();
            match &bill[self.fact]["account"]["id"] {
                Value::Null => bill[self.fact].clone(),
                account => json!({ "account": account }),
            }
        };
        READ.iter().map(read).collect()
    }

    async fn whose(&self) -> Vec<By> {
        let words = self.rent.how_paid().await[self.fact].clone();
        let now = Some(&words["now"]).filter(|now| !now.is_null());
        let all = now.into_iter().chain(words["waiting"].as_array().unwrap());
        all.map(|one| match one["said_by"]["agent"] {
            Value::Null => Alice,
            _ => Agent,
        })
        .collect()
    }
}

async fn each_row_holds(fact: &'static str) {
    for row in table() {
        let (told, case) = (Told::new(fact).await, row.case);
        for word in row.had {
            assert_eq!(told.tell(*word).await.0, 200, "{case}");
        }
        let before = told.rent.everything().await;

        let said = told.tell(row.said).await;

        let is_as_before = told.rent.everything().await == before;
        match row.then {
            Refused(day) => {
                refused(&said, "answered_by_member", day, case);
                refused(&said, "answered_by_member", fact, case);
                assert!(is_as_before, "{case}: it wrote");
            }
            Nothing => {
                assert_eq!(said.0, 200, "{case}");
                assert!(is_as_before, "{case}: it wrote");
            }
            Written => assert!(!is_as_before, "{case}: it wrote nothing"),
        }
        let reads = row.reads.map(|colour| told.value(colour));
        assert_eq!(told.reads().await, reads, "{case}");
        assert_eq!(told.whose().await, row.whose, "{case}");
    }
}

#[tokio::test]
async fn each_row_of_the_designs_table_holds_for_what_pays() {
    each_row_holds("paid_from").await;
}

#[tokio::test]
async fn each_row_of_the_designs_table_holds_for_autopay() {
    each_row_holds("autopay").await;
}

/// A word stays the member's who said it first.
#[tokio::test]
async fn another_member_repeats_a_word_and_it_stays_the_first_ones() {
    let rent = Rent::weekly().await;
    let (alice, identity) = (rent.world.alice, &rent.world.server.identity);
    let check = Check::AssumedForTests;
    let invite = identity.create_invite(&alice, check, Role::Member, None);
    let invite = invite.await.unwrap();
    let mut key = rent.world.server.authenticator();
    let member = key.enroll(&invite, "bob", "Bob").await;
    let bob = Actor {
        member,
        role: Role::Member,
        via: Via::Session(coffer_server::testkit::session_of(member)),
    };
    let body = how(json!({"autopay": true, "from": THIS_MONTH}));
    rent.alice_tells(body.clone()).await;
    let before = rent.everything().await;

    rent.says(&bob, body).await.unwrap();

    assert!(rent.everything().await == before, "it is said already");
    let theirs = how(json!({"autopay": false, "from": THIS_MONTH}));
    rent.says(&bob, theirs).await.unwrap();
    let now = rent.how_paid().await["autopay"]["now"].clone();
    assert_eq!(now["said_by"]["member"], json!(member), "his own word");
}

#[tokio::test]
async fn a_word_holds_from_a_day_of_last_month_to_next_month() {
    let rent = Rent::weekly().await;
    for (from, status) in [
        ("2026-09-30", 422),
        ("2026-10-01", 200),
        ("2026-12-31", 200),
        ("2027-01-01", 422),
    ] {
        let said = rent.agent_tells(how(json!({"autopay": true, "from": from})));
        assert_eq!(said.await.0, status, "{from}");
    }
    let (_, said) = rent.agent_tells(how(json!({"autopay": false}))).await;
    let now = &said["plan_item"]["how_paid"]["autopay"]["now"];
    assert_eq!(now["from"], THIS_MONTH, "left out, this month");
    for nothing in [json!({"from": SECOND}), json!({})] {
        assert_eq!(rent.agent_tells(how(nothing)).await.0, 422);
    }
}

/// Decided on 30 November and written on 1 December, because a night went by or because an admin
/// put the household's clocks ahead: the day sent stays, and one left out is the new month's first.
#[tokio::test]
async fn the_day_goes_by_the_households_when_it_is_written() {
    for by_zone in [false, true] {
        let rent = Rent::weekly().await;
        rent.days_go_by(15);
        let ledger = rent.world.server.app_state().ledger;
        let says = async |body: &Value| {
            let asked = input(body);
            let said = ledger.answer_bills(&rent.world.alice, id(&rent.item), &asked);
            said.await.map(|said| json!(said.plan_item.how_paid))
        };
        let autopay = |is_on: bool| how(json!({ "autopay": is_on }));
        let from = |from: &str| how(json!({"paid_from": other("Green card"), "from": from}));
        let given = from(NEXT_MONTH);
        let said = says(&autopay(true)).await.unwrap();
        assert_eq!(said["autopay"]["now"]["from"], THIS_MONTH, "still November");
        assert!(says(&from("2027-01-31")).await.is_err(), "too far yet");

        if by_zone {
            let ahead = json!({"timezone": "Pacific/Kiritimati"});
            rent.world.settings(&ahead).await;
        } else {
            rent.days_go_by(1);
        }

        let said = says(&given).await.unwrap();
        assert_eq!(said["paid_from"]["now"]["from"], NEXT_MONTH, "{by_zone}");
        let said = says(&autopay(false)).await.unwrap();
        assert_eq!(said["autopay"]["now"]["from"], NEXT_MONTH, "{by_zone}");
        for (day, is_allowed) in [
            ("2026-10-31", false),
            (THIS_MONTH, true),
            ("2027-01-31", true),
            ("2027-02-01", false),
        ] {
            assert_eq!(says(&from(day)).await.is_ok(), is_allowed, "{day}");
        }
    }
}

/// Sent on 30 November, it waits for another write, and it is 1 December once that is done: because
/// midnight went by, or because that write put the household's clocks ahead. The day it goes by is
/// the one when it is written.
#[tokio::test]
async fn the_day_goes_by_the_households_when_its_turn_to_write_comes() {
    for by_zone in [false, true] {
        for (from, holds_from) in [
            (None, Some(NEXT_MONTH)),
            (Some(NEXT_MONTH), Some(NEXT_MONTH)),
            (Some("2027-01-31"), Some("2027-01-31")),
            (Some("2026-10-31"), None),
        ] {
            let case = format!("by zone {by_zone}, from {from:?}");
            let rent = Rent::weekly().await;
            rent.days_go_by(15);
            let mut said = json!({"autopay": true});
            if let Some(from) = from {
                said["from"] = json!(from);
            }
            let store = &rent.world.server.store;
            let mut other = store.begin().await.unwrap();
            let goes_by = async {
                writers_in_line(store, 1).await;
                if by_zone {
                    let ahead = IanaZone::parse("Pacific/Kiritimati").unwrap();
                    let today = date(2026, 12, 1);
                    let set = other.set_household_zone(Some(&ahead), today);
                    set.await.unwrap();
                } else {
                    rent.days_go_by(1);
                }
                other.commit().await.unwrap();
            };
            let both = async { tokio::join!(rent.says(&rent.world.alice, how(said)), goes_by) };

            let (said, ()) = timeout(SOON, both).await.unwrap();

            assert_eq!(said.is_ok(), holds_from.is_some(), "{case}");
            let words = &rent.how_paid().await["autopay"];
            let waiting = words["waiting"].as_array().unwrap().first();
            let word = words["now"].as_object().map(|_| &words["now"]);
            let word = word.or(waiting);
            let day = word.map(|word| word["from"].as_str().unwrap().to_owned());
            assert_eq!(day.as_deref(), holds_from, "{case}");
        }
    }
}

/// A one-off due last month is told now. Its word has no day, the last one counts, and it follows
/// the bill to another date.
#[tokio::test]
async fn a_one_off_has_one_word_whenever_its_bill_is() {
    let rent = rent().await;
    let on = |on: &str| json!({"type": "one_off", "on": on});
    let boiler = outflow("Boiler", 50_000, rent.category, &on("2026-10-20"));
    let rent = rent.with_item(&boiler).await;
    let before = rent.everything().await;
    let dated = json!({"autopay": true, "from": "2026-10-20"});
    let (status, problem) = rent.agent_tells(how(dated)).await;
    assert_eq!(status, 422);
    assert!(problem["detail"].as_str().unwrap().contains("one-off"));
    assert!(rent.everything().await == before, "it wrote");

    for is_on in [true, false] {
        let both = json!({"autopay": is_on, "paid_from": other("Green card")});
        assert_eq!(rent.agent_tells(how(both)).await.0, 200);
        let words = rent.how_paid().await["autopay"].clone();
        assert_eq!(words["now"]["value"], is_on);
        assert_eq!(words["now"]["from"], Value::Null);
        assert_eq!(words["waiting"], json!([]));
    }
    for day in ["2026-10-20", "2026-12-20"] {
        rent.change(&json!({"schedule": on(day)})).await;
        let reads = (day.to_owned(), json!(false), other("Green card"));
        assert_eq!(by_date(&rent).await, [reads]);
        let listed = rent.items_by_agents().await;
        assert_eq!(listed["shown"][0]["from"], day, "its bill's date");
    }

    rent.alice_tells(how(json!({"autopay": null}))).await;
    let again = rent.agent_tells(how(json!({"autopay": true}))).await;
    refused(&again, "answered_by_member", "autopay", "a one-off");
}

/// A recurring item is judged by what it is in the month of the day, and keeps its words when it is
/// a bill no more.
#[tokio::test]
async fn only_a_bill_is_told_how_it_is_paid() {
    let told = async |rent: &Rent, from: &str| {
        let said = rent.agent_tells(how(json!({"autopay": true, "from": from})));
        said.await.0.as_u16()
    };
    let to = |spending: &str| json!({"spending": spending, "effective_from": "next_month"});
    let rent = Rent::weekly().await;
    rent.change(&to("budget")).await;
    assert_eq!(told(&rent, NEXT_MONTH).await, 422, "a budget by then");
    assert_eq!(told(&rent, "2026-10-01").await, 200, "a bill last month");
    rent.change(&json!({"spending": "budget"})).await;
    assert_eq!(told(&rent, THIS_MONTH).await, 422, "a budget now");
    let now = rent.how_paid().await["autopay"]["now"].clone();
    assert_eq!(now["value"], true, "it keeps what was said");

    let mut budget = outflow("Food", 1_000, rent.category, &weekly());
    budget["spending"] = json!("budget");
    let rent = rent.with_item(&budget).await;
    rent.change(&to("bill")).await;
    assert_eq!(told(&rent, THIS_MONTH).await, 422, "a budget still");
    assert_eq!(told(&rent, NEXT_MONTH).await, 200, "a bill by then");

    let mut pay = outflow("Pay", 1_000, rent.category, &weekly());
    pay["direction"] = json!("inflow");
    pay["category"] = json!(rent.world.category("Pay", "income").await);
    let rent = rent.with_item(&pay).await;
    assert_eq!(told(&rent, THIS_MONTH).await, 422, "income");

    let trip = json!({"type": "goal", "start_on": THIS_MONTH, "due_on": "2027-06-01"});
    let trip = outflow("Trip", 1_000, rent.category, &trip);
    let rent = rent.with_item(&trip).await;
    let mut body = how(json!({"autopay": true}));
    body["revision"] = json!("any");
    assert_eq!(rent.put(&body).await.0, 404, "a goal has no bills");

    let paused = Rent::weekly().await;
    paused.change(&json!({"active": false})).await;
    assert_eq!(told(&paused, THIS_MONTH).await, 200, "paused");
    paused.change(&json!({"active": true})).await;
    assert_eq!(by_date(&paused).await[0].1, true);
}

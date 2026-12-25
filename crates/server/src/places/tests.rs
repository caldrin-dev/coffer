use coffer_domain::ids::AgentTokenId;
use tokio::sync::oneshot;
use tokio::task::yield_now;

use super::*;
use crate::tasks::Outliving;

const LIMITS: Limits = Limits {
    running: 2,
    entries: 4,
    reports: 2,
    wait: WAIT,
};

const READ: Needs = Needs {
    running: true,
    ..Needs::NOTHING
};
const REPORT: Needs = Needs {
    report: true,
    ..READ
};
const WRITE: Needs = Needs { turn: true, ..READ };

fn token() -> Credential {
    Credential::Agent(AgentTokenId::new())
}

fn places() -> Arc<Places> {
    Arc::new(Places::new(LIMITS))
}

async fn held(places: &Arc<Places>, credential: Credential, needs: Needs) -> Held {
    let entry = places.enter(credential).unwrap();
    entry.hold(needs).await.unwrap()
}

#[test]
fn there_are_two_or_three_report_places_and_nobody_gets_them_all() {
    for (processors, reports, share) in [(1, 2, 1), (2, 2, 1), (3, 2, 1), (4, 3, 2), (64, 3, 2)] {
        assert_eq!(reports_on(processors), reports, "{processors} processors");
        let limits = Limits { reports, ..LIMITS };
        assert_eq!(limits.report_share(), share, "{processors} processors");
    }
}

#[test]
fn one_request_too_many_is_refused_at_once_and_only_its_credential() {
    let (places, one, other) = (places(), token(), token());
    let mut entries: Vec<_> = (0..4).map(|_| places.enter(one).unwrap()).collect();
    assert_eq!(places.enter(one).unwrap_err(), Refusal::TooMany);
    assert!(places.enter(other).is_ok());
    entries.pop();
    assert!(places.enter(one).is_ok());
}

#[tokio::test(start_paused = true)]
async fn all_waiting_has_one_deadline() {
    let (places, one) = (places(), token());
    let writing = held(&places, one, WRITE).await;
    let next = tokio::spawn(places.enter(one).unwrap().hold(WRITE));
    let reading = held(&places, one, READ).await;
    let began = Instant::now();

    // The turn comes after 20 s, and then a running place would, but 10 s later.
    tokio::time::sleep(Duration::from_secs(20)).await;
    let another = tokio::spawn(places.enter(one).unwrap().hold(READ));
    yield_now().await;
    drop(writing);
    let another = another.await.unwrap().unwrap();
    assert_eq!(next.await.unwrap().unwrap_err(), Refusal::NoPlace);
    assert_eq!(began.elapsed(), WAIT);

    drop((reading, another));
    assert_eq!(places.credentials_now(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_providers_place_is_waited_for_until_the_same_deadline() {
    let (places, one, outliving) = (places(), token(), Outliving::default());
    let mut taken = Vec::new();
    while outliving.has_room() {
        taken.extend(outliving.place().await);
    }
    let began = Instant::now();
    let reading = held(&places, one, READ).await;
    let another = held(&places, one, READ).await;
    let waits = tokio::spawn(places.enter(one).unwrap().hold(READ));
    tokio::time::sleep(Duration::from_secs(20)).await;
    drop(reading);
    let held = waits.await.unwrap().unwrap();
    let got = holding(held, async { outliving.place().await.is_some() }).await;
    assert!(!got, "none came free");
    assert_eq!(began.elapsed(), WAIT, "20 s of it for a running place");
    assert_eq!(places.take_refused().unwrap().no_place, 1);
    drop((another, taken));
}

#[tokio::test]
async fn reports_that_wait_leave_a_place_to_read_in() {
    let (places, one) = (places(), token());
    let _report = held(&places, one, REPORT).await;
    let _waits = tokio::spawn(places.enter(one).unwrap().hold(REPORT));
    yield_now().await;
    let reading = places.enter(one).unwrap().hold(READ);
    timeout_at(Instant::now() + Duration::from_secs(5), reading)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn what_waited_and_left_gives_everything_back() {
    let (places, one) = (places(), token());
    let reading = [
        held(&places, one, READ).await,
        held(&places, one, READ).await,
    ];
    // It has the turn and waits for a running place.
    let waits = tokio::spawn(places.enter(one).unwrap().hold(WRITE));
    yield_now().await;
    waits.abort();
    assert!(waits.await.unwrap_err().is_cancelled());
    drop(reading);
    held(&places, one, WRITE).await;
    assert_eq!(places.credentials_now(), 0);
}

#[tokio::test]
async fn a_task_started_by_the_work_holds_its_places_until_it_ends() {
    let (places, one) = (places(), token());
    let (release, released) = oneshot::channel::<()>();
    let held = held(&places, one, WRITE).await;
    let (started, start) = oneshot::channel();
    let starting = async { started.send(tokio::spawn(carried(released))).unwrap() };
    holding(held, starting).await;
    let outliving = start.await.unwrap();
    assert_eq!(places.credentials_now(), 1, "the work goes on");
    release.send(()).unwrap();
    outliving.await.unwrap().unwrap();
    assert_eq!(places.credentials_now(), 0);
}

#[test]
fn what_was_refused_is_counted_by_kind_and_forgotten_once_told() {
    let (places, one, other) = (places(), token(), token());
    assert_eq!(places.take_refused(), None);
    places.refuse(other, Refusal::TooMany);
    places.refuse(one, Refusal::NoPlace);
    places.refuse(one, Refusal::LateBody);
    let refused = Refused {
        too_many: 1,
        no_place: 1,
        late_body: 1,
        most: Some((one, 2)),
    };
    assert_eq!(places.take_refused(), Some(refused));
    assert_eq!(places.take_refused(), None);
}

impl Places {
    fn credentials_now(&self) -> usize {
        locked(&self.shares).len()
    }
}

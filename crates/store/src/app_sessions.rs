//! App sessions: what the phone app acts through. One is stored when a passkey approves it and
//! waits, unusable, until its one-use code is exchanged for a token. Only the hash of that token
//! is stored. One that was used keeps its row after it ends, so the audit log can name it.

use coffer_domain::identity::AppLabel;
use coffer_domain::ids::{AppSessionId, MemberId};
use jiff::{SignedDuration, Timestamp};
use sqlx::Row as _;
use sqlx::sqlite::SqliteRow;

use crate::convert::{parsed, text, time};
use crate::members::expect_one;
use crate::{Store, StoreError, StoreTx};

/// How long an app session lasts without use.
pub const APP_SESSION_IDLE: SignedDuration = SignedDuration::from_hours(90 * 24);

/// How long an app session lasts at most, from the passkey that approved it.
pub const APP_SESSION_LIFETIME: SignedDuration = SignedDuration::from_hours(365 * 24);

/// Whether a row's time isn't over at `?1`: its token's, or its code's while it waits.
macro_rules! in_time {
    () => {
        "(absolute_expires_at > ?1 \
          AND CASE WHEN token_hash IS NULL THEN waits_until ELSE idle_expires_at END > ?1)"
    };
}

/// Whether a row still works, or still waits for its code, at `?1`.
macro_rules! live {
    () => {
        concat!("(ended_at IS NULL AND ", in_time!(), ")")
    };
}

/// What an [`AppSessionRecord`] is read from.
macro_rules! columns {
    () => {
        "id, member_id, label, started_at, last_used_at, idle_expires_at, absolute_expires_at"
    };
}

/// An app session that was started. The token hash is never read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSessionRecord {
    pub id: AppSessionId,
    pub member: MemberId,
    pub label: AppLabel,
    pub started_at: Timestamp,
    pub last_used_at: Timestamp,
    pub idle_expires_at: Timestamp,
    pub absolute_expires_at: Timestamp,
}

/// An app session a passkey approved.
#[derive(Debug, Clone)]
pub struct NewAppSession {
    pub member: MemberId,
    pub label: AppLabel,
    pub created_at: Timestamp,
    /// Until when its code may be exchanged.
    pub waits_until: Timestamp,
}

/// An app session that worked, or waited for its code, until it was ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedAppSession {
    pub id: AppSessionId,
    pub member: MemberId,
    pub label: AppLabel,
}

fn label(row: &SqliteRow) -> Result<AppLabel, StoreError> {
    AppLabel::parse(&text(row, "label")?).map_err(StoreError::backend)
}

fn record_from_row(row: &SqliteRow) -> Result<AppSessionRecord, StoreError> {
    Ok(AppSessionRecord {
        id: parsed(row, "id")?,
        member: parsed(row, "member_id")?,
        label: label(row)?,
        started_at: time(row, "started_at")?,
        last_used_at: time(row, "last_used_at")?,
        idle_expires_at: time(row, "idle_expires_at")?,
        absolute_expires_at: time(row, "absolute_expires_at")?,
    })
}

fn ended_from_row(row: &SqliteRow) -> Result<EndedAppSession, StoreError> {
    Ok(EndedAppSession {
        id: parsed(row, "id")?,
        member: parsed(row, "member_id")?,
        label: label(row)?,
    })
}

fn after(time: Timestamp, by: SignedDuration) -> Result<i64, StoreError> {
    time.checked_add(by)
        .map(Timestamp::as_millisecond)
        .map_err(|_| StoreError::Invalid("an app session's end out of range"))
}

impl StoreTx {
    /// Store a session that can't be used yet, and delete those whose code expired unused.
    ///
    /// # Errors
    ///
    /// Backend failures, among them a `waits_until` not after `created_at`.
    pub async fn insert_app_session(
        &mut self,
        new: NewAppSession,
    ) -> Result<AppSessionId, StoreError> {
        sqlx::query("DELETE FROM app_sessions WHERE token_hash IS NULL AND waits_until <= ?")
            .bind(new.created_at.as_millisecond())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        let id = AppSessionId::new();
        sqlx::query(
            "INSERT INTO app_sessions \
             (id, member_id, label, created_at, waits_until, absolute_expires_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(new.member.to_string())
        .bind(new.label.as_str())
        .bind(new.created_at.as_millisecond())
        .bind(new.waits_until.as_millisecond())
        .bind(after(new.created_at, APP_SESSION_LIFETIME)?)
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(id)
    }

    /// Make a waiting session usable with the token behind `token_hash`, once.
    ///
    /// # Errors
    ///
    /// `NotFound` if it doesn't wait any more: started, ended, expired or deleted, or its
    /// member is disabled; also if `now` is before it was approved. `Conflict` if the token
    /// hash already exists.
    pub async fn start_app_session(
        &mut self,
        id: AppSessionId,
        token_hash: [u8; 32],
        now: Timestamp,
    ) -> Result<AppSessionRecord, StoreError> {
        let row = sqlx::query(concat!(
            "UPDATE app_sessions SET token_hash = ?2, started_at = ?1, last_used_at = ?1, \
             idle_expires_at = min(?3, absolute_expires_at) \
             WHERE id = ?4 AND token_hash IS NULL AND created_at <= ?1 AND ",
            live!(),
            " AND EXISTS (SELECT 1 FROM members \
             WHERE members.id = app_sessions.member_id AND disabled_at IS NULL) RETURNING ",
            columns!()
        ))
        .bind(now.as_millisecond())
        .bind(token_hash.as_slice())
        .bind(after(now, APP_SESSION_IDLE)?)
        .bind(id.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        record_from_row(&row)
    }

    /// When a session in use was last used, ended or expired or not.
    ///
    /// # Errors
    ///
    /// `NotFound` if there is no such session, or it never started.
    pub async fn app_session_last_used(
        &mut self,
        id: AppSessionId,
    ) -> Result<Timestamp, StoreError> {
        let row = sqlx::query(
            "SELECT last_used_at FROM app_sessions WHERE id = ? AND last_used_at IS NOT NULL",
        )
        .bind(id.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        time(&row, "last_used_at")
    }

    /// Record use and slide the idle expiry, never past the absolute one. A `now` before the
    /// last use moves neither back.
    ///
    /// # Errors
    ///
    /// `NotFound` if the session isn't in use any more.
    pub async fn touch_app_session(
        &mut self,
        id: AppSessionId,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(concat!(
            "UPDATE app_sessions SET last_used_at = max(last_used_at, ?1), \
             idle_expires_at = max(idle_expires_at, min(?2, absolute_expires_at)) \
             WHERE id = ?3 AND token_hash IS NOT NULL AND ",
            live!()
        ))
        .bind(now.as_millisecond())
        .bind(after(now, APP_SESSION_IDLE)?)
        .bind(id.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// End one session of `member`, waiting or in use.
    ///
    /// # Errors
    ///
    /// `NotFound` if the member has no such session that still works or waits.
    pub async fn end_app_session(
        &mut self,
        member: MemberId,
        id: AppSessionId,
        now: Timestamp,
    ) -> Result<EndedAppSession, StoreError> {
        let row = sqlx::query(concat!(
            "UPDATE app_sessions SET ended_at = ?1 WHERE id = ?2 AND member_id = ?3 AND ",
            live!(),
            " RETURNING id, member_id, label"
        ))
        .bind(now.as_millisecond())
        .bind(id.to_string())
        .bind(member.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        ended_from_row(&row)
    }

    /// End every session of `member`, or of every member when `None`, waiting ones and those
    /// expired included. Returns those that still worked or waited at `now`, oldest first.
    ///
    /// # Errors
    ///
    /// Backend failures only.
    pub async fn end_app_sessions(
        &mut self,
        member: Option<MemberId>,
        now: Timestamp,
    ) -> Result<Vec<EndedAppSession>, StoreError> {
        let rows = sqlx::query(concat!(
            "UPDATE app_sessions SET ended_at = ?1 \
             WHERE ended_at IS NULL AND (?2 IS NULL OR member_id = ?2) \
             RETURNING id, member_id, label, ",
            in_time!(),
            " AS worked"
        ))
        .bind(now.as_millisecond())
        .bind(member.map(|id| id.to_string()))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut ended = Vec::new();
        for row in &rows {
            if row.try_get("worked").map_err(StoreError::from_sqlx)? {
                ended.push(ended_from_row(row)?);
            }
        }
        ended.sort_unstable_by_key(|session| session.id);
        Ok(ended)
    }
}

impl Store {
    /// The session in use behind `token_hash`. Whether its member may still sign in is the
    /// caller's to check, as for a browser session.
    ///
    /// # Errors
    ///
    /// `NotFound` when there is none, or it ended or expired.
    pub async fn find_live_app_session(
        &self,
        token_hash: &[u8; 32],
        now: Timestamp,
    ) -> Result<AppSessionRecord, StoreError> {
        let row = sqlx::query(concat!(
            "SELECT ",
            columns!(),
            " FROM app_sessions WHERE token_hash = ?2 AND ",
            live!()
        ))
        .bind(now.as_millisecond())
        .bind(token_hash.as_slice())
        .fetch_one(&self.pool)
        .await
        .map_err(StoreError::from_sqlx)?;
        record_from_row(&row)
    }

    /// Whether `member`'s session `id` is in use: started, and neither ended nor expired.
    ///
    /// # Errors
    ///
    /// Backend failures only.
    pub async fn app_session_is_live(
        &self,
        member: MemberId,
        id: AppSessionId,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        sqlx::query_scalar(concat!(
            "SELECT EXISTS (SELECT 1 FROM app_sessions \
             WHERE id = ?2 AND member_id = ?3 AND token_hash IS NOT NULL AND ",
            live!(),
            ")"
        ))
        .bind(now.as_millisecond())
        .bind(id.to_string())
        .bind(member.to_string())
        .fetch_one(&self.pool)
        .await
        .map_err(StoreError::from_sqlx)
    }

    /// `member`'s sessions in use, oldest first. One that waits for its code isn't among them.
    ///
    /// # Errors
    ///
    /// Backend failures only.
    pub async fn list_app_sessions(
        &self,
        member: MemberId,
        now: Timestamp,
    ) -> Result<Vec<AppSessionRecord>, StoreError> {
        sqlx::query(concat!(
            "SELECT ",
            columns!(),
            " FROM app_sessions WHERE member_id = ?2 AND token_hash IS NOT NULL AND ",
            live!(),
            " ORDER BY id"
        ))
        .bind(now.as_millisecond())
        .bind(member.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(record_from_row)
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
    use coffer_domain::identity::{Actor, DisplayName, Role, Username, Via};
    use coffer_domain::ids::AuditEventId;

    use super::*;
    use crate::{AuditFilter, NewMember, PageRequest};

    const DAY: i64 = 24 * 60 * 60 * 1_000;
    /// When every session here is approved.
    const START: i64 = 1_000 * DAY;
    const CODE: i64 = 60_000;

    fn at(ms: i64) -> Timestamp {
        Timestamp::from_millisecond(ms).unwrap()
    }

    async fn open() -> (tempfile::TempDir, Store, MemberId, MemberId) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();
        let mut members = Vec::new();
        let mut tx = store.begin().await.unwrap();
        for name in ["alice", "bob"] {
            let id = MemberId::new();
            tx.insert_member(NewMember {
                id,
                username: Username::parse(name).unwrap(),
                display_name: DisplayName::parse(name).unwrap(),
                role: Role::Admin,
                created_at: at(0),
            })
            .await
            .unwrap();
            members.push(id);
        }
        tx.commit().await.unwrap();
        (dir, store, members[0], members[1])
    }

    async fn waiting(store: &Store, member: MemberId) -> AppSessionId {
        let mut tx = store.begin().await.unwrap();
        let id = tx
            .insert_app_session(NewAppSession {
                member,
                label: AppLabel::parse("Ada's phone").unwrap(),
                created_at: at(START),
                waits_until: at(START + CODE),
            })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn start(
        store: &Store,
        id: AppSessionId,
        hash: u8,
        now: i64,
    ) -> Result<AppSessionRecord, StoreError> {
        let mut tx = store.begin().await?;
        let record = tx.start_app_session(id, [hash; 32], at(now)).await?;
        tx.commit().await?;
        Ok(record)
    }

    async fn in_use(store: &Store, member: MemberId, hash: u8) -> AppSessionId {
        let id = waiting(store, member).await;
        start(store, id, hash, START).await.unwrap().id
    }

    async fn touch(store: &Store, id: AppSessionId, now: i64) -> Result<(), StoreError> {
        let mut tx = store.begin().await?;
        tx.touch_app_session(id, at(now)).await?;
        tx.commit().await
    }

    async fn works(store: &Store, hash: u8, now: i64) -> bool {
        match store.find_live_app_session(&[hash; 32], at(now)).await {
            Ok(_) => true,
            Err(StoreError::NotFound) => false,
            Err(other) => panic!("{other:?}"),
        }
    }

    fn missing<T>(answer: &Result<T, StoreError>) -> bool {
        matches!(answer, Err(StoreError::NotFound))
    }

    fn actor(member: MemberId, app: AppSessionId) -> Actor {
        Actor {
            member,
            role: Role::Admin,
            via: Via::App(app),
        }
    }

    async fn gone(store: &Store, actor: &Actor, now: i64) -> bool {
        matches!(
            store.begin_for(actor, at(now)).await,
            Err(StoreError::ActorGone)
        )
    }

    #[tokio::test]
    async fn a_session_is_unusable_until_started_and_starts_once() {
        let (_dir, store, alice, _) = open().await;
        let id = waiting(&store, alice).await;
        assert!(
            !store
                .app_session_is_live(alice, id, at(START))
                .await
                .unwrap()
        );
        assert!(gone(&store, &actor(alice, id), START).await);

        let record = start(&store, id, 1, START + CODE - 1).await.unwrap();
        assert_eq!((record.id, record.member), (id, alice));
        assert_eq!(record.label.as_str(), "Ada's phone");
        assert!(works(&store, 1, START + CODE).await, "it outlives its code");
        assert!(
            store
                .app_session_is_live(alice, id, at(START))
                .await
                .unwrap()
        );

        assert!(
            missing(&start(&store, id, 2, START + 1).await),
            "a second time"
        );
        assert!(!works(&store, 2, START + 1).await);
    }

    #[tokio::test]
    async fn a_code_that_came_late_starts_nothing_and_its_row_goes() {
        let (_dir, store, alice, _) = open().await;
        let late = waiting(&store, alice).await;
        assert!(missing(&start(&store, late, 1, START + CODE).await));

        let used = in_use(&store, alice, 2).await;
        let mut tx = store.begin().await.unwrap();
        tx.insert_app_session(NewAppSession {
            member: alice,
            label: AppLabel::parse("another").unwrap(),
            created_at: at(START + CODE),
            waits_until: at(START + 2 * CODE),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM app_sessions ORDER BY id")
            .fetch_all(&store.pool)
            .await
            .unwrap();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&used.to_string()), "one that was used stays");
        assert!(!ids.contains(&late.to_string()));
    }

    #[tokio::test]
    async fn a_session_ends_after_90_days_unused_and_a_year_in_all() {
        let (_dir, store, alice, _) = open().await;
        let id = in_use(&store, alice, 1).await;
        let idle = START + 90 * DAY;
        assert!(works(&store, 1, idle - 1).await);
        assert!(!works(&store, 1, idle).await);
        assert!(gone(&store, &actor(alice, id), idle).await);

        assert!(
            missing(&touch(&store, id, idle).await),
            "one that idled out isn't revived"
        );
        for day in [80, 160, 240, 320, 364] {
            touch(&store, id, START + day * DAY).await.unwrap();
        }
        let year = START + 365 * DAY;
        assert!(works(&store, 1, year - 1).await);
        assert!(!works(&store, 1, year).await);
        assert!(gone(&store, &actor(alice, id), year).await);
    }

    #[tokio::test]
    async fn an_earlier_time_takes_no_use_and_no_expiry_back() {
        let (_dir, store, alice, _) = open().await;
        let id = in_use(&store, alice, 1).await;
        for day in [10, 5, -5] {
            touch(&store, id, START + day * DAY).await.unwrap();
        }
        let record = store
            .find_live_app_session(&[1; 32], at(START + 10 * DAY))
            .await
            .unwrap();
        assert_eq!(record.last_used_at, at(START + 10 * DAY), "the last use");
        assert_eq!(record.idle_expires_at, at(START + 100 * DAY), "its end");
    }

    #[tokio::test]
    async fn an_exchange_dated_before_the_approval_starts_nothing() {
        let (_dir, store, alice, _) = open().await;
        let id = waiting(&store, alice).await;
        let early = start(&store, id, 1, START - 1).await;
        assert!(missing(&early), "{early:?}");
        assert!(start(&store, id, 1, START).await.is_ok(), "it still waits");
    }

    #[tokio::test]
    async fn a_write_checks_the_app_session_again() {
        let (_dir, store, alice, bob) = open().await;
        let id = in_use(&store, alice, 1).await;
        let alices = actor(alice, id);
        drop(store.begin_for(&alices, at(START)).await.unwrap());
        assert!(
            gone(&store, &actor(bob, id), START).await,
            "another member's"
        );
        assert!(gone(&store, &actor(alice, AppSessionId::new()), START).await);

        let mut tx = store.begin().await.unwrap();
        tx.set_member_role(alice, Role::Member).await.unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(
            store.begin_for(&alices, at(START)).await,
            Err(StoreError::NoLongerAdmin)
        ));

        let ended = in_use(&store, bob, 2).await;
        let mut tx = store.begin().await.unwrap();
        tx.end_app_session(bob, ended, at(START)).await.unwrap();
        tx.commit().await.unwrap();
        assert!(gone(&store, &actor(bob, ended), START).await, "ended");

        let waits = waiting(&store, alice).await;
        let mut tx = store.begin().await.unwrap();
        tx.set_member_disabled(alice, at(START)).await.unwrap();
        tx.commit().await.unwrap();
        assert!(gone(&store, &alices, START).await, "a disabled member's");
        assert!(missing(&start(&store, waits, 3, START).await));
    }

    #[tokio::test]
    async fn one_session_is_ended_by_its_own_member_only() {
        let (_dir, store, alice, bob) = open().await;
        let (kept, ended) = (
            in_use(&store, alice, 1).await,
            in_use(&store, alice, 2).await,
        );
        let waits = waiting(&store, alice).await;
        let mut tx = store.begin().await.unwrap();
        assert!(missing(&tx.end_app_session(bob, ended, at(START)).await));
        for id in [ended, waits] {
            let answer = tx.end_app_session(alice, id, at(START)).await.unwrap();
            assert_eq!((answer.id, answer.member), (id, alice));
            assert!(missing(&tx.end_app_session(alice, id, at(START)).await));
        }
        tx.commit().await.unwrap();

        assert!(works(&store, 1, START).await && !works(&store, 2, START).await);
        assert!(missing(&start(&store, waits, 3, START).await));
        let listed = store.list_app_sessions(alice, at(START)).await.unwrap();
        assert_eq!(listed.iter().map(|one| one.id).collect::<Vec<_>>(), [kept]);
    }

    #[tokio::test]
    async fn ending_them_all_reaches_the_waiting_and_answers_with_what_worked() {
        let (_dir, store, alice, bob) = open().await;
        let used = in_use(&store, alice, 1).await;
        let waits = waiting(&store, alice).await;
        let bobs = in_use(&store, bob, 2).await;
        assert_eq!(
            store
                .list_app_sessions(alice, at(START))
                .await
                .unwrap()
                .len(),
            1,
            "one that waits isn't listed"
        );
        let ids = |ended: Vec<EndedAppSession>| ended.iter().map(|one| one.id).collect::<Vec<_>>();

        let mut tx = store.begin().await.unwrap();
        let ended = tx.end_app_sessions(Some(alice), at(START)).await.unwrap();
        assert_eq!(ids(ended), [used, waits]);
        let again = tx.end_app_sessions(Some(alice), at(START)).await.unwrap();
        assert_eq!(ids(again), []);
        tx.commit().await.unwrap();
        assert!(!works(&store, 1, START).await);
        assert!(missing(&start(&store, waits, 3, START).await));
        assert!(works(&store, 2, START).await, "another member's stays");

        let expired = waiting(&store, alice).await;
        let mut tx = store.begin().await.unwrap();
        let ended = tx.end_app_sessions(None, at(START + CODE)).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(ids(ended), [bobs], "one whose code expired didn't work");
        assert!(missing(&start(&store, expired, 4, START).await));
    }

    #[tokio::test]
    async fn losing_the_server_key_ends_them_and_one_alone_shows_a_key_was_used() {
        let (_dir, store, alice, _) = open().await;
        let mut tx = store.begin().await.unwrap();
        assert!(!tx.server_key_was_used().await.unwrap());
        drop(tx);
        let used = in_use(&store, alice, 1).await;
        let waits = waiting(&store, alice).await;
        let mut tx = store.begin().await.unwrap();
        assert!(tx.server_key_was_used().await.unwrap());
        let ended = tx.end_key_bound_access(at(START)).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            ended
                .app_sessions
                .iter()
                .map(|one| one.id)
                .collect::<Vec<_>>(),
            [used, waits]
        );
        assert!(!works(&store, 1, START).await);
    }

    #[tokio::test]
    async fn the_audit_log_names_the_app_after_its_session_ended() {
        let (_dir, store, alice, _) = open().await;
        let app = in_use(&store, alice, 1).await;
        let actor = actor(alice, app);
        let mut tx = store.begin_for(&actor, at(START)).await.unwrap();
        tx.append_audit(
            at(START),
            &AuditEntry {
                actor: (&actor).into(),
                action: "x".into(),
                entity_type: "x".into(),
                entity_id: "x".into(),
                changes: AuditChanges::new(),
            },
        )
        .await
        .unwrap();
        tx.end_app_sessions(None, at(START)).await.unwrap();
        tx.commit().await.unwrap();

        let log = store
            .list_audit(&AuditFilter::default(), &PageRequest::default())
            .await
            .unwrap();
        assert_eq!(log.items[0].actor, AuditActor::App { member: alice, app });
        let label = log.items[0].app_label.as_ref().unwrap();
        assert_eq!(label.as_str(), "Ada's phone");
    }

    #[tokio::test]
    async fn the_schema_refuses_an_app_beside_another_actor_and_a_half_started_session() {
        let (_dir, store, alice, _) = open().await;
        for (case, columns, values) in [
            (
                "agent",
                "actor_kind, actor_member_id, actor_agent_id",
                "'member', 'm', 'a'",
            ),
            (
                "system",
                "actor_kind, actor_system_reason",
                "'system', 'sync'",
            ),
        ] {
            let sql = format!(
                "INSERT INTO audit_events (id, at, action, entity_type, entity_id, \
                 changes_json, actor_app_id, {columns}) \
                 VALUES ('{}', 0, 'x', 'x', 'x', '{{}}', 'p', {values})",
                AuditEventId::new()
            );
            refused(&store, case, sql).await;
        }
        let id = waiting(&store, alice).await;
        for set in [
            "token_hash = zeroblob(32)",
            "started_at = created_at, last_used_at = created_at, idle_expires_at = created_at",
            "token_hash = zeroblob(31), started_at = created_at, last_used_at = created_at, \
             idle_expires_at = created_at",
            "token_hash = zeroblob(32), started_at = created_at, last_used_at = created_at, \
             idle_expires_at = absolute_expires_at + 1",
            "waits_until = created_at",
            "label = ''",
        ] {
            let sql = format!("UPDATE app_sessions SET {set} WHERE id = '{id}'");
            refused(&store, set, sql).await;
        }
    }

    async fn refused(store: &Store, case: &str, sql: String) {
        let err = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&store.pool)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, sqlx::Error::Database(db) if db.is_check_violation()),
            "{case}"
        );
    }
}

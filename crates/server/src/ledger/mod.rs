//! The ledger: accounts and their balances, categories, rules, transactions, the
//! resolution of possible duplicates, planned items, and the members a reader sees.
//! Every operation authorizes through the policy, with account access from
//! the [`AccessResolver`], and writes its audit entry in the same
//! transaction as its change.

pub mod accounts;
pub mod agent_activity;
pub mod agent_questions;
pub mod agent_reports;
mod agent_words;
mod balances;
pub mod bill_answers;
pub mod bill_names;
pub mod bills;
pub mod buckets;
pub mod buyers;
pub mod categories;
pub mod coming;
pub mod covers;
pub mod duplicates;
pub mod emergency_funds;
pub mod forecast;
pub mod free_money;
pub mod future;
pub mod manual_rates;
pub mod members;
mod needs_a_look;
pub mod net_worth;
pub mod plan_items;
pub mod plan_report;
pub mod projection;
pub mod review_count;
pub mod rules;
pub mod settings;
pub mod settlements;
pub mod spending;
mod spending_comparison;
mod stale;
pub mod thresholds;
pub mod transactions;
pub mod transfer_links;
mod unseen;

use std::sync::Arc;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use coffer_domain::audit::{AuditChanges, AuditEntry};
use coffer_domain::fx::{FxRate, RateObservation, UnusualEntry};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::policy::{
    AccountLevel, Action, Denied, WriteArea, authorize, authorize_account, authorize_change,
    authorize_every_account, authorize_every_account_change,
};
use coffer_domain::time::Clock;
use coffer_store::{OpenedBills, Store, StoreError, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::Serialize;

pub use self::stale::Stale;
use self::unseen::Readers;
use crate::auth::{AccessResolver, AuthError, denied_message};
use crate::config::{Config, FxProviderKind};
use crate::household_time::HouseholdTime;
use crate::http::idempotency::IdempotencySlot;
use crate::http::problem::{Outcome, Problem, ProblemCode};
use crate::tasks::Outliving;

/// The ledger service.
pub struct Ledger {
    store: Store,
    clock: Arc<dyn Clock>,
    access: Readers,
    /// The household's zone and day (spec §8.7).
    time: HouseholdTime,
    /// Whether this server fetches rates at all, which is why one may be missing.
    rate_provider_configured: bool,
    /// The name coffer is reached at, which no order's address may have.
    own_host: String,
    /// Where rules run and are taken back, whoever still waits for the answer.
    rule_work: Outliving,
    /// Where the words of payments are counted, whoever still waits for them.
    word_counts: Outliving,
}

impl std::fmt::Debug for Ledger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ledger").finish_non_exhaustive()
    }
}

impl Ledger {
    /// The service over `store`, as `config` has it.
    #[must_use]
    pub fn new(
        store: Store,
        clock: Arc<dyn Clock>,
        access: Arc<AccessResolver>,
        config: &Config,
    ) -> Self {
        let timezone = config.default_timezone.clone();
        // Every clone of the store shares it, so a sync's writes are matched like the ledger's.
        let matcher = crate::bills::Matcher::new(Arc::clone(&clock), timezone.clone());
        store.match_bills_with(Arc::new(matcher));
        Self {
            time: HouseholdTime::new(store.clone(), Arc::clone(&clock), timezone),
            store,
            clock,
            access: Readers(access),
            rate_provider_configured: config.fx_provider != FxProviderKind::Off,
            own_host: config.public_url.host_str().unwrap_or_default().to_owned(),
            rule_work: rules::places(),
            word_counts: crate::bills::naming::count_places(),
        }
    }

    /// The household's day, as it is now.
    pub(crate) async fn today(&self) -> Result<Date, LedgerError> {
        Ok(self.time.today().await?)
    }

    /// The name of the zone that applies while the settings choose none.
    pub(crate) fn default_zone_name(&self) -> &str {
        self.time.default_name()
    }

    /// The household's zone, as it is now.
    pub(crate) async fn timezone(&self) -> Result<TimeZone, LedgerError> {
        Ok(self.time.zone().await?)
    }

    /// Whether `actor` may use `account` at `level`, decided before a
    /// create reserves its idempotency key. Says nothing of whether the
    /// account exists.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] when the account is hidden or visible below
    /// `level`; a failure to resolve access.
    pub async fn authorize_account_access(
        &self,
        actor: &Actor,
        account: AccountId,
        level: AccountLevel,
    ) -> Result<(), LedgerError> {
        let access = self.access.resolve(actor).await?;
        authorize_account(actor, &access, account, level)?;
        Ok(())
    }

    /// Whether `actor` may perform an action needing `level` on every
    /// account (the policy's rule table), decided before a create reserves
    /// its idempotency key.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless every account is granted at least
    /// `level`; a failure to resolve access.
    pub async fn authorize_every_account_access(
        &self,
        actor: &Actor,
        level: AccountLevel,
    ) -> Result<(), LedgerError> {
        let access = self.access.resolve(actor).await?;
        authorize_every_account(actor, &access, level)?;
        Ok(())
    }

    /// Whether `actor` may create or change categories and category groups:
    /// they are shared by every account, so an `all` grant at write is
    /// needed, and from a token its categories area. Decided before a create
    /// reserves its idempotency key.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without [`Action::WriteHousehold`], the area
    /// or write access to every account; a failure to resolve access.
    pub async fn authorize_category_write(&self, actor: &Actor) -> Result<(), LedgerError> {
        self.authorize_shared_change(actor, WriteArea::Categories)
            .await
    }

    /// Whether `actor` may make a change belonging to `area` to data every
    /// account shares.
    async fn authorize_shared_change(
        &self,
        actor: &Actor,
        area: WriteArea,
    ) -> Result<(), LedgerError> {
        authorize_change(actor, Action::WriteHousehold, area)?;
        let access = self.access.resolve(actor).await?;
        authorize_every_account_change(actor, &access, area)?;
        Ok(())
    }

    /// Whether `actor` may change data every account shares, for a change
    /// belonging to no area.
    async fn authorize_shared_write(&self, actor: &Actor) -> Result<(), LedgerError> {
        authorize(actor, Action::WriteHousehold)?;
        self.authorize_every_account_access(actor, AccountLevel::Write)
            .await
    }
}

/// How many bytes of its hash a digest keeps: 16 characters, short enough for an agent to copy
/// for each transaction of a page, and two values never share one by chance.
const DIGEST_BYTES: usize = 12;

/// A digest of `value`, to tell whether what was read has changed since without keeping it.
/// Opaque, and only ever compared.
pub(crate) fn digest_of(value: &impl Serialize) -> Result<String, LedgerError> {
    let written = serde_json::to_vec(value)
        .map_err(|_| LedgerError::Internal("what a digest is of can't be written"))?;
    let hash = blake3::hash(&written);
    let (kept, _) = hash.as_bytes().split_at(DIGEST_BYTES);
    Ok(URL_SAFE_NO_PAD.encode(kept))
}

/// Whether `text` has the shape of what [`digest_of`] answers.
pub(crate) fn is_digest(text: &str) -> bool {
    text.len() == DIGEST_BYTES / 3 * 4
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// What a change of plan would part from its bill, the one of `on`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PartedBill {
    #[error(
        "a member or an agent linked payment {transaction} to the bill of {on}, which would have no \
         date any more, or whose date another bill would take: unlink that payment first, or make \
         the change from a later month"
    )]
    Payment {
        transaction: TransactionId,
        on: Date,
    },
    #[error(
        "a member or an agent answered for a bill whose date another bill would take, which that \
         answer isn't about: choose another day for the bill of {on}, or make the change from a \
         later month"
    )]
    Answer { on: Date },
}

fn payments_text(payments: &[TransactionId], others: usize) -> String {
    let payments: Vec<String> = payments.iter().map(ToString::to_string).collect();
    let payments = payments.join(", ");
    match others {
        0 => payments,
        1 => format!("{payments} and 1 other"),
        _ => format!("{payments} and {others} others"),
    }
}

/// Why a ledger operation failed. Every message is safe to show the
/// requester: none echoes input.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LedgerError {
    /// The actor may not perform the action.
    #[error("{}", denied_message(*.0))]
    Denied(Denied),
    /// The token's area opens the action, but not on this; the message says on what.
    #[error("{0}")]
    BeyondArea(&'static str),
    /// No such resource.
    #[error("not found")]
    NotFound,
    /// A submitted value is not acceptable; the message says which.
    #[error("{0}")]
    Invalid(&'static str),
    /// The text at `index` of the orders sent is no order. `why` never holds the text.
    #[error("orders[{index}]: {why}")]
    Order {
        index: usize,
        why: coffer_domain::orders::OrderError,
    },
    /// What was sent as the label of a card that isn't in coffer is none. `why` never holds it.
    #[error("{0}")]
    PaidFromLabel(coffer_domain::bills::PaidFromLabelError),
    /// A manual rate is odd against a published one nearby and wasn't confirmed. It says both,
    /// which are validated rates, since the person has to compare them.
    #[error("{}", unusual_rate_words(*entered, *unusual))]
    UnusualRate {
        entered: FxRate,
        unusual: UnusualEntry,
    },
    /// The change conflicts with the current state.
    #[error("{1}")]
    Conflict(ProblemCode, &'static str),
    /// A change of plan would part what somebody said of a bill from that bill. Whoever may change
    /// the plan reads every account, so it names the payment.
    #[error("{0}")]
    PartsBill(PartedBill),
    /// What is said of a bill doesn't fit what was paid or said of it before. Whoever answers for a
    /// bill reads every account, so the text names the payment and the bills.
    #[error("{1}")]
    BillConflict(ProblemCode, String),
    /// An agent's change, whatever it is of, would open bills that members closed.
    #[error("{}", crate::bills::whose::opens(.0))]
    OpensBill(OpenedBills),
    /// A bill said to be paid another way may have been paid by these payments, the closest in
    /// amount. Whoever answers for a bill reads every account.
    #[error(
        "the bill of {on} may have been paid by {}: say which one paid it in `paid_by`, or that \
         none did in `not_paid_by`",
        payments_text(.payments, *.others)
    )]
    MayHavePaid {
        on: Date,
        payments: Vec<TransactionId>,
        /// How many more there are than `payments`.
        others: usize,
    },
    /// A bill said to be still owed was closed by a payment that pays bills of the item on other
    /// dates too: `dates` names the first of them and counts the others.
    #[error(
        "a payment of the bill of {on} also pays this item's bills of {dates}, which would be owed \
         again too: if it isn't this item's payment at all, say so in `not_paid_by`; if it only \
         didn't pay the bill of {on}, take back what was said of that bill, then say `still_owed` \
         again"
    )]
    PaysOtherBills { on: Date, dates: String },
    /// The caller sent the revision of a version that is no longer what it would read. Every
    /// refusal for a revision is this one. What changed is named only to a caller who may
    /// change it.
    #[error("{0}")]
    ChangedSince(Stale),
    /// No place came free to run a rule or take back its work in, or the server is stopping.
    /// Nothing was started, so the same request can be sent again.
    #[error("Nothing was done: coffer is running other rules or stopping. Try again shortly.")]
    RulesBusy,
    /// No place came free to count the words of payments in, or the server is stopping.
    #[error(
        "Nothing was read: coffer is counting the words of payments for others or stopping. Try \
         again shortly."
    )]
    WordsBusy,
    /// The server is stopping, so a rule's run or its taking back ended between two batches.
    #[error(
        "coffer is stopping, so this ended before it was through. What it did stays. Send it \
         again to carry on."
    )]
    RuleCutShort,
    /// A rule's run or its taking back was refused or failed after it had changed
    /// something, which stays: it answers as `source`, saying the outcome is unknown.
    #[error("{0}")]
    PartlyDone(#[source] Box<LedgerError>),
    /// Resolving the actor's access failed.
    #[error(transparent)]
    Auth(AuthError),
    /// A local step (such as serializing a response) failed.
    #[error("internal error")]
    Internal(&'static str),
    /// The database failed.
    #[error("storage error")]
    Store(#[source] StoreError),
    /// Operation `index` of a batch failed with `source`; the batch was not
    /// applied.
    #[error("operations[{index}]: {source}")]
    Operation {
        index: usize,
        #[source]
        source: Box<LedgerError>,
    },
}

impl LedgerError {
    /// `self`, raised by work that commits in steps and had made `changed` changes by then.
    /// Being cut short already says so, and that sending it again carries on.
    fn after(self, changed: u32) -> Self {
        if changed == 0 || matches!(self, Self::RuleCutShort) {
            return self;
        }
        Self::PartlyDone(Box::new(self))
    }

    /// `error`, raised by operation `index` of a batch. A storage or
    /// internal failure stays as it is: it is not the operation's fault.
    #[must_use]
    pub fn operation(index: usize, error: Self) -> Self {
        match error {
            Self::Store(_) | Self::Internal(_) | Self::Auth(_) => error,
            other => Self::Operation {
                index,
                source: Box::new(other),
            },
        }
    }

    /// `self`, raised as a whole batch was committed. If it opens a bill that a member closed, it is
    /// the error of the operation that `which` says did.
    fn of_batch(self, which: impl FnOnce(&OpenedBills) -> Option<usize>) -> Self {
        let Self::OpensBill(opened) = &self else {
            return self;
        };
        match which(opened) {
            Some(index) => Self::operation(index, self),
            None => self,
        }
    }
}

impl From<StoreError> for LedgerError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::OpensBill(opened) => Self::OpensBill(opened),
            // Through `AuthError`, which says what a write by an actor who is gone answers.
            err => Self::from(AuthError::from(err)),
        }
    }
}

impl From<Denied> for LedgerError {
    fn from(denied: Denied) -> Self {
        Self::Denied(denied)
    }
}

impl From<AuthError> for LedgerError {
    fn from(err: AuthError) -> Self {
        match err {
            AuthError::Denied(denied) => Self::Denied(denied),
            AuthError::NotFound => Self::NotFound,
            AuthError::Store(store) => Self::Store(store),
            other => Self::Auth(other),
        }
    }
}

/// The `Retry-After` of [`LedgerError::RulesBusy`], after the wait it already had (limits
/// spec §5).
const RULES_RETRY_SECONDS: u32 = 5;

/// What is odd about a manual rate, both numbers said.
fn unusual_rate_words(entered: FxRate, unusual: UnusualEntry) -> String {
    let RateObservation { on, rate } = unusual.published();
    let compared =
        format!("this rate is {entered} per euro, but the published rate of {on} is {rate}");
    let verdict = match unusual {
        UnusualEntry::WrongWayRound(_) => "It looks like it was entered the wrong way round",
        UnusualEntry::FarFrom(_) => "That is more than 1.5 times away, so it may be a slip",
    };
    format!(
        "{compared}. {verdict}: it should be how much of the currency one euro buys. To keep it \
         anyway, confirm it."
    )
}

impl From<LedgerError> for Problem {
    fn from(err: LedgerError) -> Self {
        let message = err.to_string();
        match err {
            LedgerError::Denied(denied) => Self::from(denied),
            LedgerError::BeyondArea(_) => {
                Self::new(StatusCode::FORBIDDEN, ProblemCode::Forbidden, "Forbidden")
                    .with_detail(message)
            }
            LedgerError::NotFound => Self::not_found(),
            LedgerError::Invalid(_) | LedgerError::Order { .. } | LedgerError::PaidFromLabel(_) => {
                Self::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ProblemCode::Invalid,
                    "Invalid value",
                )
                .with_detail(message)
            }
            LedgerError::UnusualRate { .. } => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                ProblemCode::UnusualRate,
                "Unusual rate",
            )
            .with_detail(message),
            LedgerError::Conflict(code, _) | LedgerError::BillConflict(code, _) => {
                Self::new(StatusCode::CONFLICT, code, "Conflict").with_detail(message)
            }
            LedgerError::OpensBill(_) => Self::new(
                StatusCode::CONFLICT,
                ProblemCode::AnsweredByMember,
                "Conflict",
            )
            .with_detail(message)
            // The commit refuses all of it. A rule that did a part before says so over this.
            .with_outcome(Outcome::NotStarted),
            LedgerError::ChangedSince(stale) => {
                Self::new(StatusCode::CONFLICT, ProblemCode::Conflict, "Conflict")
                    .with_detail(message)
                    .with_stale(stale.things())
            }
            LedgerError::PartsBill(_)
            | LedgerError::MayHavePaid { .. }
            | LedgerError::PaysOtherBills { .. } => {
                Self::new(StatusCode::CONFLICT, ProblemCode::Conflict, "Conflict")
                    .with_detail(message)
            }
            LedgerError::RulesBusy => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ProblemCode::Busy,
                "Too many rules are running",
            )
            .with_detail(message)
            .with_retry_after(RULES_RETRY_SECONDS)
            // The place comes before the first batch.
            .with_outcome(Outcome::NotStarted),
            LedgerError::WordsBusy => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ProblemCode::Busy,
                "Too many counts of words are running",
            )
            .with_detail(message)
            .with_retry_after(RULES_RETRY_SECONDS)
            .with_outcome(Outcome::NotStarted),
            LedgerError::RuleCutShort => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ProblemCode::Busy,
                "coffer is stopping",
            )
            .with_detail(message)
            .with_outcome(Outcome::Unknown),
            LedgerError::PartlyDone(source) => Self::from(*source).partly_done(),
            LedgerError::Auth(auth) => Self::from(auth),
            // The status and code of the failure, its detail prefixed with the operation's
            // index. The transaction's id is only in a `ChangedSince`, whose caller may write
            // to it: any other failure may be that it can't see it.
            LedgerError::Operation { source, .. } => {
                let mut problem = Self::from(*source);
                problem.detail = Some(message);
                problem
            }
            LedgerError::Store(StoreError::InvalidCursor) => Self::new(
                StatusCode::BAD_REQUEST,
                ProblemCode::InvalidCursor,
                "Invalid pagination cursor",
            ),
            LedgerError::Internal(_) | LedgerError::Store(_) => {
                tracing::error!(error = ?err, "request failed");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ProblemCode::Internal,
                    "Internal error",
                )
            }
        }
    }
}

/// Appends one audit entry by `actor` inside `tx`, so it commits or rolls
/// back with the change it records.
async fn audit(
    tx: &mut StoreTx,
    now: Timestamp,
    actor: &Actor,
    action: &str,
    entity_type: &str,
    entity_id: impl std::fmt::Display,
    changes: AuditChanges,
) -> Result<(), LedgerError> {
    tx.append_audit(
        now,
        &AuditEntry {
            actor: actor.into(),
            action: action.to_owned(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.to_string(),
            changes,
        },
    )
    .await?;
    Ok(())
}

/// Completes `slot`, when a key was sent, with the `201 Created` response
/// `view` inside `tx`, so the key, the resource and its audit entry commit
/// together.
async fn complete_created(
    tx: &mut StoreTx,
    slot: Option<IdempotencySlot>,
    view: &impl serde::Serialize,
) -> Result<(), LedgerError> {
    if let Some(slot) = slot {
        let json = serde_json::to_string(view)
            .map_err(|_| LedgerError::Internal("response serialization failed"))?;
        let status = StatusCode::CREATED.as_u16();
        tx.complete_idempotency(slot.owner(), slot.key(), status, &json)
            .await?;
    }
    Ok(())
}

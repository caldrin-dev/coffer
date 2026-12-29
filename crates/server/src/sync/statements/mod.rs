//! Bringing in a card statement a person shares, again and again, overlapping or not (the
//! statement import design, §3, §5 and §7): what a file would do, and doing it once.
//!
//! A line has no id, so its print stands for it. For a print the file lists n times, the import
//! lists the n lowest-numbered records of it, after adding those that are missing. An import only
//! ever adds: it never removes a purchase and never changes one. A line that may be a correction
//! of a purchase already there lands beside it, on the list of possible duplicates. Two purchases
//! that the file lists both leave that list: they are two.
//!
//! An account fed by statements is fed by nothing else, except purchases entered by hand.

use std::sync::Arc;
use std::time::Duration;

use coffer_domain::accounts::{AccountKind, AccountName};
use coffer_domain::audit::{AuditChanges, AuditEntry};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, StatementImportId, StatementOperationId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::policy::{
    AccountAccess, AccountLevel, AccountScope, Action, authorize, authorize_every_account,
};
use coffer_domain::time::Clock;
use coffer_store::{
    AccountRecord, NewStatementImport, StatementCounts, StatementImportRecord, Store, StoreTx,
};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use tokio::sync::{Mutex, MutexGuard};

mod asking_again;
mod may_be_one;
mod reading;
mod undoing;

pub(crate) use self::asking_again::{may_have_been_asked, once_parted};
pub(crate) use self::may_be_one::{Pair, pair};
pub use self::reading::PreviewPlace;
pub(crate) use self::resembling::MOST_CHECKED;

use self::reading::Previews;
use self::resembling::around;
use self::standing::{Standing, by_print, records_for};
pub use self::types::{
    Elsewhere, ImportError, ImportRequest, Imported, NotListed, Preview, Receipt, Target,
    UndoPreview,
};
use self::worked::{Added, Covered, Listing, Worked};
use super::SyncError;
use super::apply::statements::add;
use super::apply::sync_actor;
use crate::auth::AccessResolver;
use crate::canonical::drop_candidates;
use crate::household_time::HouseholdTime;
use crate::ledger::accounts::{NewAccountInput, ValidNewAccount};
use crate::ledger::buyers::unknown_buyers;
use crate::ledger::{Ledger, LedgerError};
use crate::statement::{Layout, Statement, read};

mod resembling;
mod standing;
mod types;
mod worked;

/// What the first account for statements is called, unless the person says otherwise.
pub const NEW_ACCOUNT_NAME: &str = "Apple Card";

/// How long an import waits for another one.
const WAIT: Duration = Duration::from_secs(10);

/// How many records all imports together may list: about ten years of a file every day.
const MOST_LISTED: u64 = 500_000;

/// How many entries an account may hold around a file's days: 50 a day over the longest file.
/// All of them are read, by an import under the write lock.
const MOST_AROUND: u32 = 20_000;

/// The same for a receipt read later: with the 5,000 lines the import itself may add, so that one
/// just made is always told whole.
const MOST_IN_RECEIPT: u32 = MOST_AROUND + 5_000;

const BANK_FEEDS: &str =
    "A bank feeds this account, or did. A statement needs an account of its own.";
const NOT_A_CARD: &str = "a statement goes to a credit card account";
const CLOSED: &str = "the account is closed";
const OTHER_CURRENCY: &str = "the statement is in another currency than the account";
const TOO_MANY: &str = "Undo older imports first: coffer keeps no more of them.";

fn internal(what: &'static str) -> ImportError {
    LedgerError::Internal(what).into()
}

fn count(items: usize) -> u32 {
    u32::try_from(items).unwrap_or(u32::MAX)
}

/// Refuses a closed account and one in another currency than the file's.
fn ensure_fits(account: &AccountRecord, currency: Currency) -> Result<(), SyncError> {
    if account.closed_at.is_some() {
        return Err(SyncError::Conflict(CLOSED));
    }
    if account.currency != currency {
        return Err(SyncError::Conflict(OTHER_CURRENCY));
    }
    Ok(())
}

/// Refuses an account that a bank feeds, or fed, and a first statement for one that isn't a
/// credit card. One that took statements goes on taking them, whatever its kind is since.
async fn ensure_takes_statements(
    tx: &mut StoreTx,
    account: &AccountRecord,
) -> Result<(), SyncError> {
    if tx.fed_by_a_bank(account.id).await? {
        return Err(SyncError::Conflict(BANK_FEEDS));
    }
    if account.kind != AccountKind::CreditCard && tx.statement_feed(account.id).await?.is_none() {
        return Err(SyncError::Conflict(NOT_A_CARD));
    }
    Ok(())
}

/// The account a file goes to and its name, or no account and the name of a new one.
async fn destination(
    tx: &mut StoreTx,
    target: &Target,
    currency: Currency,
) -> Result<(Option<AccountRecord>, AccountName), SyncError> {
    match target {
        Target::Account(id) => {
            let account = tx.get_account(*id).await?;
            ensure_fits(&account, currency)?;
            let name = account.name.clone();
            Ok((Some(account), name))
        }
        Target::New { name } => {
            let name = AccountName::parse(name).map_err(|err| SyncError::Invalid(err.message()))?;
            Ok((None, name))
        }
    }
}

/// What an import's lines are about: the purchases that hold now what they stood for, or once it
/// is undone those that it left.
struct Found {
    standing: Standing,
    not_listed: NotListed,
    kept: Vec<TransactionId>,
    /// `not_listed` wasn't worked out.
    too_many_around: bool,
}

/// `most` is how many entries around the import's days are compared with it: past that, what it
/// doesn't list isn't told. `None` where the import has just counted them.
async fn found(
    tx: &mut StoreTx,
    import: &StatementImportRecord,
    most: Option<u32>,
) -> Result<Found, ImportError> {
    if import.undone.is_some() {
        return Ok(Found {
            standing: Standing::by([]),
            not_listed: NotListed::default(),
            kept: undoing::left_by(tx, import.id).await?,
            too_many_around: false,
        });
    }
    let days = (import.first_cleared_on, import.last_cleared_on);
    let feed = tx.statement_feed(import.account).await?;
    let feed = feed.ok_or_else(|| internal("an import into an account without statements"))?;
    let listed = tx.statement_import_lines(import.id).await?;
    let standing = Standing::by(listed.iter().map(|one| &one.record));
    let around = around(days);
    if let Some(most) = most
        && tx
            .statement_period_exceeds(import.account, around, most)
            .await?
    {
        return Ok(Found {
            standing,
            not_listed: NotListed::default(),
            kept: Vec::new(),
            too_many_around: true,
        });
    }
    let mut purchases = tx
        .statement_purchases(import.account, feed.id, around)
        .await?;
    purchases.retain(|one| one.since < import.number);
    let added = listed.iter().filter(|one| one.added);
    let covered = Covered::by(
        listed.iter().map(|one| (one.made_on, one.cleared_on)),
        added.map(|one| Added {
            made_on: one.made_on,
            cleared_on: one.cleared_on,
            amount_minor: one.amount_minor,
            description: one.description.clone(),
        }),
    );
    let not_listed = covered.map(|days| days.not_listed(&purchases, &standing));
    Ok(Found {
        standing,
        not_listed: not_listed.unwrap_or_default(),
        kept: Vec::new(),
        too_many_around: false,
    })
}

async fn receipt(
    tx: &mut StoreTx,
    import: &StatementImportRecord,
    found: &Found,
) -> Result<Receipt, ImportError> {
    let StatementCounts {
        added,
        already_there,
        not_final,
    } = import.counts;
    let about = [found.standing.listed(), found.kept.clone()].concat();
    // Whoever imports sees every account, or is refused before anything is read.
    let names = tx.buyer_names(&AccountScope::All).await?;
    let on_these = tx.buyer_keys_of(&about).await?;
    Ok(Receipt {
        unknown_buyers: unknown_buyers(&names, Some(&on_these)),
        id: import.id,
        account: import.account,
        member: import.member,
        from: import.first_cleared_on,
        until: import.last_cleared_on,
        listed: added + already_there + not_final,
        new: added,
        already_there,
        not_final,
        to_check: tx.count_flagged(&about).await?,
        merged_but_two: found.standing.merged_but_two(),
        listed_as_before: found.standing.listed_as_before(),
        not_listed: found.not_listed.clone(),
        too_many_around: found.too_many_around,
        imported_at: import.imported_at,
        undone_at: import.undone.map(|(at, _)| at),
        kept: found.kept.clone(),
    })
}

/// Takes off the list of possible duplicates each two purchases that show a line of the file
/// each: it proves that they are two. One that the file lists only as it was before stays asked
/// about, since that line may be another purchase's.
async fn settle_proven(
    tx: &mut StoreTx,
    now: Timestamp,
    standing: &Standing,
) -> Result<(), ImportError> {
    let proven = tx.questions_among(&standing.shown()).await?;
    Ok(drop_candidates(tx, now, &sync_actor(), &proven).await?)
}

/// The service that imports statements.
pub struct StatementImports {
    store: Store,
    clock: Arc<dyn Clock>,
    access: Arc<AccessResolver>,
    time: HouseholdTime,
    /// One import runs at a time: each may hold the write lock for seconds.
    running: Mutex<()>,
    previews: Previews,
    wait: Duration,
    most_listed: u64,
    most_around: u32,
    /// How many entries a receipt read later is compared with.
    most_in_receipt: u32,
}

impl std::fmt::Debug for StatementImports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatementImports").finish_non_exhaustive()
    }
}

impl StatementImports {
    #[must_use]
    pub fn new(
        store: Store,
        clock: Arc<dyn Clock>,
        access: Arc<AccessResolver>,
        timezone: TimeZone,
    ) -> Self {
        Self {
            time: HouseholdTime::new(store.clone(), Arc::clone(&clock), timezone),
            store,
            clock,
            access,
            running: Mutex::new(()),
            previews: Previews::default(),
            wait: WAIT,
            most_listed: MOST_LISTED,
            most_around: MOST_AROUND,
            most_in_receipt: MOST_IN_RECEIPT,
        }
    }

    /// This service not telling what an import doesn't list, in a receipt read later, once more
    /// than `most` entries are around its days.
    #[must_use]
    pub fn with_most_in_receipt(mut self, most: u32) -> Self {
        self.most_in_receipt = most;
        self
    }

    /// This service waiting `wait` for another import, and refusing one after which imports
    /// would list more than `most_listed` records.
    #[must_use]
    pub fn with_limits(mut self, wait: Duration, most_listed: u64) -> Self {
        self.wait = wait;
        self.most_listed = most_listed;
        self
    }

    /// This service refusing a file around whose days the account holds more than `most_around`
    /// entries.
    #[must_use]
    pub fn with_most_around(mut self, most_around: u32) -> Self {
        self.most_around = most_around;
        self
    }

    /// Only a person imports and undoes: never an agent token, whatever it may change.
    async fn authorize(&self, actor: &Actor) -> Result<AccountAccess, SyncError> {
        authorize(actor, Action::ImportStatements)?;
        let access = self.access.resolve(actor).await?;
        authorize_every_account(actor, &access, AccountLevel::Write)?;
        Ok(access)
    }

    /// Waits for the import or the undo that runs.
    async fn turn(&self) -> Result<MutexGuard<'_, ()>, ImportError> {
        tokio::time::timeout(self.wait, self.running.lock())
            .await
            .map_err(|_| ImportError::Busy)
    }

    /// The statement, and the household's day it was read on.
    async fn read(
        &self,
        layout: &Layout,
        content: &[u8],
    ) -> Result<(Statement, Date), ImportError> {
        let today = self.time.today().await?;
        let statement = read(content, layout, today).map_err(ImportError::Refused)?;
        Ok((statement, today))
    }

    /// What importing `content` into `into` would do; without one, into the account of the
    /// latest import that isn't undone, or if all are, of the latest; before any, into a new one.
    /// Changes nothing.
    ///
    /// # Errors
    ///
    /// [`SyncError::Denied`] for an agent token and without write access to every account;
    /// [`ImportError::Refused`] for a file that can't be read; [`SyncError::NotFound`] for an
    /// unknown account; [`SyncError::Conflict`] for one that is closed, in another currency,
    /// fed by a bank or too full around the file's days; storage failures.
    pub async fn preview(
        &self,
        actor: &Actor,
        layout: &Layout,
        content: &[u8],
        into: Option<&Target>,
    ) -> Result<Preview, ImportError> {
        self.authorize(actor).await?;
        let (statement, _) = self.read(layout, content).await?;
        let listing = Listing::of(&statement)?;
        let currency = statement.currency;
        let mut tx = self.store.begin_read().await?;
        let target = match (into, tx.latest_statement_account(currency).await?) {
            (Some(target), _) => target.clone(),
            (None, Some(account)) => Target::Account(account),
            (None, None) => Target::New {
                name: NEW_ACCOUNT_NAME.to_owned(),
            },
        };
        let (account, name) = destination(&mut tx, &target, currency).await?;
        if let Some(account) = &account {
            ensure_takes_statements(&mut tx, account).await?;
        }
        let most = self.most_around;
        let worked = Worked::out(&mut tx, account.as_ref(), &name, &listing, most).await?;
        Ok(Preview {
            plan: worked.plan(&listing, into.is_some())?,
            ..worked.preview
        })
    }

    /// Imports a statement: adds the lines that aren't there, or answers the receipt of the
    /// import that already did. Everything is one transaction.
    ///
    /// # Errors
    ///
    /// Those of [`StatementImports::preview`]; [`ImportError::Busy`] while another import runs;
    /// [`ImportError::OperationReused`], [`ImportError::AlreadyIn`] and
    /// [`ImportError::PlanChanged`] as they say; [`SyncError::Invalid`] for a new account's name
    /// that can't be one; [`SyncError::Conflict`] when older imports have to be undone first.
    pub async fn import(
        &self,
        actor: &Actor,
        layout: &Layout,
        request: &ImportRequest<'_>,
    ) -> Result<Imported, ImportError> {
        self.authorize(actor).await?;
        let (statement, read_on) = self.read(layout, request.content).await?;
        let listing = Listing::of(&statement)?;
        let currency = statement.currency;
        let turn = self.turn().await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let operation = request.operation;
        // Before anything about the account, which may have been closed since the answer was lost.
        if let Some(import) = known_operation(&mut tx, actor, operation, &listing).await? {
            tx.commit().await?;
            drop(turn);
            return self.answer_known(import.id).await;
        }
        let (target, name) = destination(&mut tx, &request.into, currency).await?;
        let asked_for = target.as_ref().map(|account| account.id);
        let known = known_lines(&mut tx, now, actor, operation, &listing, asked_for).await?;
        if let Some(import) = known {
            tx.commit().await?;
            drop(turn);
            return self.answer_known(import.id).await;
        }
        // The household's day, and so the last day a file may have, may be another by now.
        let today = self.time.today_seen_by(&mut tx).await?;
        if today != read_on {
            read(request.content, layout, today).map_err(ImportError::Refused)?;
        }
        if let Some(account) = &target {
            ensure_takes_statements(&mut tx, account).await?;
        }
        let most = self.most_around;
        let worked = Worked::out(&mut tx, target.as_ref(), &name, &listing, most).await?;
        let plans = [worked.plan(&listing, true)?, worked.plan(&listing, false)?];
        if !plans.iter().any(|plan| plan == request.plan) {
            return Err(ImportError::PlanChanged);
        }
        let listings = tx.count_statement_listings().await?;
        if listings + u64::from(count(statement.lines.len())) > self.most_listed {
            return Err(SyncError::Conflict(TOO_MANY).into());
        }
        let account = match target {
            Some(account) => account,
            None => {
                self.new_account(&mut tx, now, actor, name.as_str(), currency)
                    .await?
            }
        };
        let import = carry_out(&mut tx, now, actor, &account, &listing, &worked, operation).await?;
        let found = found(&mut tx, &import, None).await?;
        settle_proven(&mut tx, now, &found.standing).await?;
        let receipt = receipt(&mut tx, &import, &found).await?;
        tx.commit().await?;
        tracing::info!(
            import = %import.id,
            account = %account.id,
            new = receipt.new,
            already_there = receipt.already_there,
            "statement imported"
        );
        Ok(Imported {
            receipt,
            known: false,
        })
    }

    /// The receipt of an import that was made before. Later files may have added any number of
    /// purchases on its days, so it is worked out without the write lock and in nobody's way, and
    /// compared with so many of them and no more.
    async fn answer_known(&self, import: StatementImportId) -> Result<Imported, ImportError> {
        let mut tx = self.store.begin_read().await?;
        let import = tx.get_statement_import(import).await?;
        let found = found(&mut tx, &import, Some(self.most_in_receipt)).await?;
        Ok(Imported {
            receipt: receipt(&mut tx, &import, &found).await?,
            known: true,
        })
    }

    async fn new_account(
        &self,
        tx: &mut StoreTx,
        now: Timestamp,
        actor: &Actor,
        name: &str,
        currency: Currency,
    ) -> Result<AccountRecord, ImportError> {
        let valid = ValidNewAccount::parse(NewAccountInput {
            name: name.to_owned(),
            kind: AccountKind::CreditCard,
            currency,
            liquidity: None,
            include_in_net_worth: None,
            include_in_forecast: None,
            belongs_to: None,
            beneficiary: None,
            opening_balance: None,
        })?;
        let today = self.time.today_seen_by(tx).await?;
        let (account, _) = Ledger::insert_account(tx, now, today, actor, valid).await?;
        Ok(account)
    }
}

/// The import this operation made, undone since or not.
async fn known_operation(
    tx: &mut StoreTx,
    actor: &Actor,
    operation: StatementOperationId,
    listing: &Listing<'_>,
) -> Result<Option<StatementImportRecord>, ImportError> {
    let Some(import) = tx.statement_operation(actor.member, operation).await? else {
        return Ok(None);
    };
    let import = tx.get_statement_import(import).await?;
    if import.lines_digest != listing.digest {
        return Err(ImportError::OperationReused);
    }
    Ok(Some(import))
}

/// The active import of the same lines in the account asked for, which the operation then
/// names too.
async fn known_lines(
    tx: &mut StoreTx,
    now: Timestamp,
    actor: &Actor,
    operation: StatementOperationId,
    listing: &Listing<'_>,
    asked_for: Option<AccountId>,
) -> Result<Option<StatementImportRecord>, ImportError> {
    let Some(import) = tx.active_statement_import(&listing.digest).await? else {
        return Ok(None);
    };
    if asked_for != Some(import.account) {
        let account = tx.get_account(import.account).await?;
        return Err(ImportError::AlreadyIn {
            account: account.id,
            name: account.name.as_str().to_owned(),
        });
    }
    tx.note_statement_operation(actor.member, operation, import.id)
        .await?;
    let known = audited(
        actor,
        "statement.import_known",
        import.id,
        AuditChanges::new(),
    );
    tx.append_audit(now, &known).await?;
    Ok(Some(import))
}

fn audited(
    actor: &Actor,
    action: &str,
    import: StatementImportId,
    changes: AuditChanges,
) -> AuditEntry {
    AuditEntry {
        actor: actor.into(),
        action: action.to_owned(),
        entity_type: "statement_import".to_owned(),
        entity_id: import.to_string(),
        changes,
    }
}

/// Adds what `worked` says to `account`, then writes the import, what it lists, its operation
/// and its audit entry.
async fn carry_out(
    tx: &mut StoreTx,
    now: Timestamp,
    actor: &Actor,
    account: &AccountRecord,
    listing: &Listing<'_>,
    worked: &Worked<'_>,
    operation: StatementOperationId,
) -> Result<StatementImportRecord, ImportError> {
    let feed = match tx.statement_feed(account.id).await? {
        Some(feed) => feed,
        None => {
            tx.insert_statement_feed(account.id, account.currency, actor.member, now)
                .await?
        }
    };
    let already_there = worked.preview.already_there;
    let added = add(tx, now, &feed, account, worked.entries()).await?;

    // Read again rather than kept: what is listed is what is there. What was there shows what it
    // did in the preview, and each new line shows itself, so each stands for what was shown.
    let records = tx.statement_records(feed.id, listing.days).await?;
    let lists = listing.listed_in(&records);
    let stands_for = records_for(&listing.lines(), &by_print(&records));
    let stands_for: Vec<_> = stands_for.iter().map(|record| record.id).collect();
    let lines = count(listing.statement.lines.len());
    let each_has_one = [lists.len(), stands_for.len()].map(count) == [lines, lines];
    if added + already_there != lines || !each_has_one {
        return Err(internal("an import that doesn't add up"));
    }
    let counts = StatementCounts {
        added,
        already_there,
        not_final: listing.statement.not_final,
    };
    let (first_cleared_on, last_cleared_on) = listing.days;
    let new = NewStatementImport {
        provider_account: feed.id,
        member: actor.member,
        lines_digest: listing.digest,
        first_cleared_on,
        last_cleared_on,
        counts,
        imported_at: now,
    };
    let id = tx
        .insert_statement_import(&new, &lists, &stands_for)
        .await?;
    tx.note_statement_operation(actor.member, operation, id)
        .await?;
    let changes = AuditChanges::new()
        .set("account", account.id)
        .set("provider_account", feed.id)
        .set("first_cleared_on", first_cleared_on)
        .set("last_cleared_on", last_cleared_on)
        .set("new", i64::from(added))
        .set("already_there", i64::from(already_there))
        .set("not_final", i64::from(counts.not_final));
    let entry = audited(actor, "statement.import", id, changes);
    tx.append_audit(now, &entry).await?;
    Ok(tx.get_statement_import(id).await?)
}

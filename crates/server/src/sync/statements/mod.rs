//! Bringing in a card statement a person shares, again and again, overlapping or not (the
//! statement import design, §3, §5 and §7): what a file would do, and doing it once.
//!
//! A line has no id, so its print stands for it. For a print the file lists n times, the import
//! lists the n lowest-numbered records of it, after adding those that are missing. A file never
//! removes a purchase, and changes one only when the person said its lines replace the old ones.
//!
//! An account fed by statements is fed by nothing else, except purchases entered by hand.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use coffer_domain::accounts::{AccountKind, AccountName};
use coffer_domain::audit::{AuditChanges, AuditEntry};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AccountId, StatementImportId, StatementOperationId};
use coffer_domain::money::Currency;
use coffer_domain::policy::{AccountLevel, Action, authorize, authorize_every_account};
use coffer_domain::time::Clock;
use coffer_store::{
    AccountRecord, NewStatementImport, StatementCounts, StatementImportRecord, StatementLine,
    Store, StoreTx,
};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use tokio::sync::Mutex;

pub use self::types::{
    ChangedEntry, ChangedLines, ChangedSummary, Elsewhere, ImportError, ImportRequest, Imported,
    Pick, Preview, Receipt, Shown, Target, Unclear,
};
use self::worked::{Listing, Worked};
use super::SyncError;
use super::apply::statements::{Added, add};
use crate::auth::AccessResolver;
use crate::household_time::HouseholdTime;
use crate::ledger::accounts::{NewAccountInput, ValidNewAccount};
use crate::ledger::{Ledger, LedgerError};
use crate::statement::{Layout, Statement, read};

mod changed;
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

async fn receipt(tx: &mut StoreTx, import: &StatementImportRecord) -> Result<Receipt, ImportError> {
    let StatementCounts {
        added,
        replaced,
        already_there,
        not_final,
    } = import.counts;
    Ok(Receipt {
        id: import.id,
        account: import.account,
        member: import.member,
        from: import.first_cleared_on,
        until: import.last_cleared_on,
        listed: added + replaced + already_there + not_final,
        new: added,
        replaced,
        already_there,
        not_final,
        to_check: tx.flagged_in_statement(import.id).await?,
        merged_but_two: tx.merged_in_statement(import.id).await?,
        imported_at: import.imported_at,
        undone_at: import.undone.map(|(at, _)| at),
    })
}

/// The service that imports statements.
pub struct StatementImports {
    store: Store,
    clock: Arc<dyn Clock>,
    access: Arc<AccessResolver>,
    time: HouseholdTime,
    /// One import runs at a time: each may hold the write lock for seconds.
    running: Mutex<()>,
    wait: Duration,
    most_listed: u64,
    most_around: u32,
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
            wait: WAIT,
            most_listed: MOST_LISTED,
            most_around: MOST_AROUND,
        }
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

    /// Only a person imports: never an agent token, whatever it may change.
    async fn authorize(&self, actor: &Actor) -> Result<(), SyncError> {
        authorize(actor, Action::ImportStatements)?;
        let access = self.access.resolve(actor).await?;
        authorize_every_account(actor, &access, AccountLevel::Write)?;
        Ok(())
    }

    async fn read(&self, layout: &Layout, content: &[u8]) -> Result<Statement, ImportError> {
        let today = self.time.today().await?;
        read(content, layout, today).map_err(ImportError::Refused)
    }

    /// What importing `content` into `into` would do; without one, into the account of the
    /// latest import that isn't undone, or else a new one. Changes nothing.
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
        let statement = self.read(layout, content).await?;
        let listing = Listing::of(&statement)?;
        let currency = statement.currency;
        let mut tx = self.store.begin_read().await?;
        let id = match into {
            Some(Target::Account(account)) => Some(*account),
            Some(Target::New { .. }) => None,
            None => tx.latest_statement_account(currency).await?,
        };
        let account = match id {
            Some(id) => {
                let account = tx.get_account(id).await?;
                ensure_fits(&account, currency)?;
                ensure_takes_statements(&mut tx, &account).await?;
                Some(account)
            }
            None => None,
        };
        let account_name = match (&account, into) {
            (Some(account), _) => account.name.clone(),
            (None, Some(Target::New { name })) => {
                AccountName::parse(name).map_err(|err| SyncError::Invalid(err.message()))?
            }
            (None, _) => AccountName::parse(NEW_ACCOUNT_NAME)
                .map_err(|_| internal("a card's own name can't be one"))?,
        };
        let most = self.most_around;
        let worked = Worked::out(&mut tx, account.as_ref(), currency, &listing, most).await?;
        Ok(Preview {
            plan: worked.plan()?,
            account: id,
            account_name: account_name.as_str().to_owned(),
            from: listing.days.0,
            until: listing.days.1,
            currency,
            listed: count(statement.lines.len()) + statement.not_final,
            already_there: count(worked.already_there),
            to_add: count(worked.to_add.len()),
            not_final: statement.not_final,
            looks_like_another: worked.looks_like_another,
            changed: worked.summary(&listing),
            merged_but_two: worked.merged_but_two,
            elsewhere: worked.elsewhere,
        })
    }

    /// Imports a statement: adds the lines that aren't there, or answers the receipt of the
    /// import that already did. Everything is one transaction.
    ///
    /// # Errors
    ///
    /// Those of [`StatementImports::preview`]; [`ImportError::Busy`] while another import runs;
    /// [`ImportError::OperationReused`], [`ImportError::AlreadyIn`],
    /// [`ImportError::PlanChanged`], [`ImportError::ChoiceNeeded`] and
    /// [`ImportError::PicksNeeded`] as they say; [`SyncError::Invalid`] for a new account's name
    /// that can't be one and for picks that don't fit the preview; [`SyncError::Conflict`] when
    /// older imports have to be undone first.
    pub async fn import(
        &self,
        actor: &Actor,
        layout: &Layout,
        request: &ImportRequest<'_>,
    ) -> Result<Imported, ImportError> {
        self.authorize(actor).await?;
        let statement = self.read(layout, request.content).await?;
        let listing = Listing::of(&statement)?;
        let currency = statement.currency;
        let _turn = tokio::time::timeout(self.wait, self.running.lock())
            .await
            .map_err(|_| ImportError::Busy)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        // Before anything about the account, which may have been closed since the answer was lost.
        let mut known = known_operation(&mut tx, actor, request.operation, &listing).await?;
        let mut target = None;
        if known.is_none() {
            if let Target::Account(account) = &request.into {
                let account = tx.get_account(*account).await?;
                ensure_fits(&account, currency)?;
                target = Some(account);
            }
            let asked_for = target.as_ref().map(|account| account.id);
            let operation = request.operation;
            known = known_lines(&mut tx, now, actor, operation, &listing, asked_for).await?;
        }
        if let Some(import) = known {
            let receipt = receipt(&mut tx, &import).await?;
            tx.commit().await?;
            return Ok(Imported {
                receipt,
                known: true,
            });
        }
        if let Some(account) = &target {
            ensure_takes_statements(&mut tx, account).await?;
        }
        let most = self.most_around;
        let mut worked = Worked::out(&mut tx, target.as_ref(), currency, &listing, most).await?;
        if worked.plan()? != request.plan {
            return Err(ImportError::PlanChanged);
        }
        worked.settle(request.changed, request.picks)?;
        let listings = tx.count_statement_listings().await?;
        if listings + u64::from(count(statement.lines.len())) > self.most_listed {
            return Err(SyncError::Conflict(TOO_MANY).into());
        }
        let account = match (target, &request.into) {
            (Some(account), _) => account,
            (None, Target::New { name }) => {
                self.new_account(&mut tx, now, actor, name, currency)
                    .await?
            }
            (None, Target::Account(_)) => return Err(internal("a target that wasn't read")),
        };
        let import = carry_out(&mut tx, now, actor, &account, &listing, worked, request).await?;
        let receipt = receipt(&mut tx, &import).await?;
        tx.commit().await?;
        tracing::info!(
            import = %import.id,
            account = %account.id,
            new = receipt.new,
            replaced = receipt.replaced,
            already_there = receipt.already_there,
            "statement imported"
        );
        Ok(Imported {
            receipt,
            known: false,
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
    worked: Worked,
    request: &ImportRequest<'_>,
) -> Result<StatementImportRecord, ImportError> {
    let feed = match tx.statement_feed(account.id).await? {
        Some(feed) => feed,
        None => {
            tx.insert_statement_feed(account.id, account.currency, actor.member, now)
                .await?
        }
    };
    let already_there = worked.already_there;
    let mut replaced: HashMap<String, StatementLine> = HashMap::new();
    if request.changed == Some(ChangedLines::Replace) {
        let lines = worked.to_add.iter().filter_map(|one| {
            let old = worked.purchases.get(one.changed?)?;
            Some((one.record.clone(), old.line.clone()))
        });
        replaced.extend(lines);
    }
    let entries = worked.entries(listing, request.changed);
    let Added { created, attached } = add(tx, now, &feed, account, entries).await?;

    // Read again rather than kept: what is listed is what is there.
    let records = tx.statement_records(feed.id, listing.days).await?;
    let versions = records
        .iter()
        .filter_map(|one| Some((one.id, replaced.remove(&one.provider_txn_id)?)));
    let versions: Vec<_> = versions.collect();
    tx.note_statement_versions(&versions).await?;
    let lists = listing.listed_in(&records)?;
    let lines = count(listing.statement.lines.len());
    let already_there = count(already_there);
    if created + attached + already_there != lines || count(lists.len()) != lines {
        return Err(internal("an import that doesn't add up"));
    }
    let counts = StatementCounts {
        added: created,
        replaced: attached,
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
    let id = tx.insert_statement_import(&new, &lists).await?;
    tx.note_statement_operation(actor.member, request.operation, id)
        .await?;
    let changes = AuditChanges::new()
        .set("account", account.id)
        .set("provider_account", feed.id)
        .set("first_cleared_on", first_cleared_on)
        .set("last_cleared_on", last_cleared_on)
        .set("new", i64::from(created))
        .set("replaced", i64::from(attached))
        .set("already_there", i64::from(already_there))
        .set("not_final", i64::from(counts.not_final));
    let entry = audited(actor, "statement.import", id, changes);
    tx.append_audit(now, &entry).await?;
    Ok(tx.get_statement_import(id).await?)
}

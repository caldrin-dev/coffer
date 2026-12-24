//! Bringing in a card statement a person shares, again and again, overlapping or not (the
//! statement import design, §3, §5 and §7): what a file would do, and doing it once.
//!
//! A line has no id, so its print stands for it. For a print the file lists n times, the import
//! lists the n lowest-numbered records of it, after adding those that are missing. A file never
//! removes a purchase, and changes one only when the person said its lines replace the old ones.
//!
//! An account fed by statements is fed by nothing else, except purchases entered by hand.

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use coffer_domain::accounts::AccountKind;
use coffer_domain::audit::{AuditChanges, AuditEntry};
use coffer_domain::identity::{Actor, Via};
use coffer_domain::ids::{
    AccountId, MemberId, SourceRecordId, StatementImportId, StatementOperationId, TransactionId,
};
use coffer_domain::money::Currency;
use coffer_domain::policy::{
    AccountLevel, Action, Denied, DenyReason, authorize, authorize_every_account,
};
use coffer_domain::time::Clock;
use coffer_store::{
    AccountRecord, NewStatementImport, StatementCounts, StatementImportRecord, StatementPurchase,
    StatementRecord, Store, StoreTx,
};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use tokio::sync::Mutex;

use self::changed::{MOST_DAYS_APART, later, pair};
use super::SyncError;
use super::apply::NormalizedTransaction;
use super::apply::statements::{Added, Entry, add};
use crate::auth::AccessResolver;
use crate::household_time::HouseholdTime;
use crate::ledger::accounts::{NewAccountInput, ValidNewAccount};
use crate::ledger::{Ledger, LedgerError, digest_of};
use crate::statement::{Layout, Line, Print, ReadError, Statement, read};

mod changed;

/// What the first account for statements is called, unless the person says otherwise.
pub const NEW_ACCOUNT_NAME: &str = "Apple Card";

/// How long an import waits for another one.
const WAIT: Duration = Duration::from_secs(10);

/// How many records all imports together may list: about ten years of a file every day.
const MOST_LISTED: u64 = 500_000;

/// How many changed lines a preview shows.
const CHANGED_SHOWN: usize = 50;

const BANK_FEEDS: &str =
    "A bank feeds this account, or did. A statement needs an account of its own.";
const CLOSED: &str = "the account is closed";
const OTHER_CURRENCY: &str = "the statement is in another currency than the account";
const TOO_MANY: &str = "Undo older imports first: coffer keeps no more of them.";

/// Why a statement wasn't imported. No message holds a value from the file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ImportError {
    /// The file can't be read.
    #[error("the statement was refused")]
    Refused(ReadError),
    /// Another import is running.
    #[error("another statement is being imported: try again shortly")]
    Busy,
    /// The operation was used for another file.
    #[error("this operation was used for another file")]
    OperationReused,
    /// The same lines are already in an account that wasn't the one asked for.
    #[error("This file is already in {name}. Undo that import first.")]
    AlreadyIn { account: AccountId, name: String },
    /// The import would no longer do what the preview said.
    #[error("the account has changed since the preview: look at the new one")]
    PlanChanged,
    /// Lines look like changed versions of purchases, and nobody said what to do with them.
    #[error("say whether the changed entries replace the old ones")]
    ChoiceNeeded,
    /// Anything else, as for the other changes to what feeds an account.
    #[error(transparent)]
    Sync(SyncError),
}

impl<E: Into<SyncError>> From<E> for ImportError {
    fn from(err: E) -> Self {
        Self::Sync(err.into())
    }
}

fn internal(what: &'static str) -> ImportError {
    LedgerError::Internal(what).into()
}

/// The account a statement goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Account(AccountId),
    /// A new credit card account in the file's currency.
    New {
        name: String,
    },
}

/// What to do with lines that look like changed versions of purchases already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangedLines {
    /// Each purchase shows its new line, and keeps everything a person did to it.
    Replace,
    /// Each new line is a purchase of its own.
    KeepBoth,
}

/// An import the person asked for after its preview. It has no `Debug`: it holds the file.
#[derive(Clone)]
pub struct ImportRequest<'a> {
    /// The same again, with the same file, answers the same receipt.
    pub operation: StatementOperationId,
    /// The preview's.
    pub plan: &'a str,
    pub content: &'a [u8],
    /// Needed when the preview counted any.
    pub changed: Option<ChangedLines>,
    pub into: Target,
}

/// What an entry says: a line of the file, or a purchase.
#[derive(Clone, PartialEq, Eq)]
pub struct Shown {
    pub made_on: Option<Date>,
    pub cleared_on: Date,
    pub amount_minor: i64,
    pub description: String,
}

/// A line that looks like a changed version of `purchase`.
#[derive(Clone, PartialEq, Eq)]
pub struct ChangedEntry {
    pub purchase: TransactionId,
    pub old: Shown,
    pub new: Shown,
}

/// The lines that look like changed versions of purchases already there.
#[derive(Clone, PartialEq, Eq)]
pub struct ChangedSummary {
    pub count: u32,
    /// What replacing them adds to spending, in minor units.
    pub replacing_adds_minor: i64,
    /// What keeping both adds to spending, in minor units.
    pub keeping_adds_minor: i64,
    /// The first ones, in file order.
    pub first: Vec<ChangedEntry>,
}

/// What importing a file would do.
#[derive(Clone, PartialEq, Eq)]
pub struct Preview {
    /// To send back with the import, which is refused if it would do something else by then.
    pub plan: String,
    /// The account it is about; `None` is a new one.
    pub account: Option<AccountId>,
    pub account_name: String,
    /// The first and last clearing date.
    pub from: Date,
    pub until: Date,
    pub currency: Currency,
    /// Every line of the file: those already there, those to add and those not final.
    pub listed: u32,
    pub already_there: u32,
    pub to_add: u32,
    pub not_final: u32,
    /// The account has statement entries on the file's days, and the file lists none of them.
    pub looks_like_another: bool,
    /// Purchases that are several in this file.
    pub merged_but_two: Vec<TransactionId>,
    pub changed: Option<ChangedSummary>,
}

/// Counts only: a `Debug` can reach a log line.
impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preview")
            .field("listed", &self.listed)
            .field("to_add", &self.to_add)
            .finish_non_exhaustive()
    }
}

/// What an import did, with what is true of its purchases when the receipt is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub id: StatementImportId,
    pub account: AccountId,
    pub member: MemberId,
    pub from: Date,
    pub until: Date,
    /// Every line of the file.
    pub listed: u32,
    pub new: u32,
    pub replaced: u32,
    pub already_there: u32,
    pub not_final: u32,
    /// How many of its purchases are flagged now.
    pub to_check: u32,
    /// Its purchases that are several in the file.
    pub merged_but_two: Vec<TransactionId>,
    pub imported_at: Timestamp,
    pub undone_at: Option<Timestamp>,
}

/// The answer to an import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub receipt: Receipt,
    /// Nothing was imported now: the operation or the file was known.
    pub known: bool,
}

/// The final lines of a file by their prints.
struct Listing<'a> {
    statement: &'a Statement,
    /// The first and last clearing date.
    days: (Date, Date),
    digest: [u8; 32],
    /// The positions of each print's lines, in file order.
    prints: BTreeMap<Print, Vec<usize>>,
}

impl<'a> Listing<'a> {
    fn of(statement: &'a Statement) -> Result<Self, ImportError> {
        let cleared = || statement.lines.iter().map(|line| line.cleared_on);
        let days = cleared().min().zip(cleared().max());
        let mut prints: BTreeMap<Print, Vec<usize>> = BTreeMap::new();
        for (position, line) in statement.lines.iter().enumerate() {
            prints.entry(line.print()).or_default().push(position);
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"1");
        for (print, lines) in &prints {
            for _ in lines {
                hasher.update(print.as_bytes());
            }
        }
        Ok(Self {
            statement,
            days: days.ok_or_else(|| internal("a statement without a final line"))?,
            digest: *hasher.finalize().as_bytes(),
            prints,
        })
    }

    /// Of `held`, those the file lists: for each print, as many of the lowest-numbered as it has
    /// lines.
    fn listed<'r>(&self, held: &Held<'r>) -> impl Iterator<Item = &'r StatementRecord> {
        let mut listed = Vec::new();
        for (print, lines) in &self.prints {
            let records = held.get(&key_of(*print)).into_iter();
            listed.extend(
                records
                    .flat_map(BTreeMap::values)
                    .copied()
                    .take(lines.len()),
            );
        }
        listed.into_iter()
    }
}

/// Statement records by the part of their id that names the print, then by number.
type Held<'r> = HashMap<String, BTreeMap<u32, &'r StatementRecord>>;

/// The part of a record's id that names its print.
fn key_of(print: Print) -> String {
    let mut id = print.record_id(NonZeroU32::MIN);
    let end = id.rfind(':').unwrap_or(id.len());
    id.truncate(end);
    id
}

fn by_print(records: &[StatementRecord]) -> Result<Held<'_>, ImportError> {
    let mut held: Held<'_> = HashMap::new();
    for record in records {
        let (print, number) = record
            .provider_txn_id
            .rsplit_once(':')
            .and_then(|(print, number)| Some((print, number.parse().ok()?)))
            .ok_or_else(|| internal("a statement record whose id isn't one"))?;
        let numbers = held.entry(print.to_owned()).or_default();
        numbers.insert(number, record);
    }
    Ok(held)
}

/// A line to add: its position, its record's id and the position in [`Worked::purchases`] of the
/// one it looks like a changed version of.
struct ToAdd {
    line: usize,
    record: String,
    changed: Option<usize>,
}

/// What a file would do to an account.
struct Worked {
    already_there: usize,
    /// In file order.
    to_add: Vec<ToAdd>,
    /// The purchases around the file's days that it lists no record of.
    purchases: Vec<StatementPurchase>,
    merged_but_two: Vec<TransactionId>,
    looks_like_another: bool,
}

impl Worked {
    /// Reads `account`, or takes a new one's nothing, and changes nothing.
    async fn out(
        tx: &mut StoreTx,
        account: Option<AccountId>,
        listing: &Listing<'_>,
    ) -> Result<Self, ImportError> {
        let (from, until) = listing.days;
        let mut records = Vec::new();
        let mut purchases = Vec::new();
        if let Some(account) = account
            && let Some(feed) = tx.statement_feed(account).await?
        {
            records = tx.statement_records(feed.id, listing.days).await?;
            let around = (later(from, -MOST_DAYS_APART), later(until, MOST_DAYS_APART));
            purchases = tx.statement_purchases(account, feed.id, around).await?;
        }
        let held = by_print(&records)?;
        let mut listed: BTreeMap<TransactionId, usize> = BTreeMap::new();
        for record in listing.listed(&held) {
            *listed.entry(record.transaction).or_default() += 1;
        }
        let mut to_add = Vec::new();
        for (print, lines) in &listing.prints {
            let numbers = held.get(&key_of(*print));
            let mut last = numbers
                .and_then(BTreeMap::last_key_value)
                .map_or(0, |(number, _)| *number);
            for line in lines.iter().skip(numbers.map_or(0, BTreeMap::len)) {
                let number = NonZeroU32::MIN.checked_add(last);
                let number = number.ok_or_else(|| internal("too many records of one print"))?;
                last = number.get();
                to_add.push(ToAdd {
                    line: *line,
                    record: print.record_id(number),
                    changed: None,
                });
            }
        }
        to_add.sort_by_key(|one| one.line);
        purchases.retain(|one| !listed.contains_key(&one.transaction));
        let lines: Vec<&Line> = to_add
            .iter()
            .filter_map(|one| listing.statement.lines.get(one.line))
            .collect();
        let pairs = pair(&lines, &purchases, listing.days);
        for (one, pair) in to_add.iter_mut().zip(pairs) {
            one.changed = pair;
        }
        let already_there = listed.values().sum();
        let merged = listed.iter().filter(|(_, records)| **records > 1);
        Ok(Self {
            already_there,
            to_add,
            purchases,
            merged_but_two: merged.map(|(transaction, _)| *transaction).collect(),
            looks_like_another: !records.is_empty() && already_there == 0,
        })
    }

    /// The lines that look like changed versions of a purchase, each with it.
    fn changed<'s>(
        &'s self,
        listing: &'s Listing<'_>,
    ) -> impl Iterator<Item = (&'s Line, &'s StatementPurchase)> {
        self.to_add.iter().filter_map(|one| {
            let line = listing.statement.lines.get(one.line)?;
            Some((line, self.purchases.get(one.changed?)?))
        })
    }

    /// A digest of the account, the lines to add and the purchases they may replace, as those
    /// are shown.
    fn plan(&self, account: Option<AccountId>) -> Result<String, ImportError> {
        let to_add: Vec<_> = self
            .to_add
            .iter()
            .map(|one| {
                let purchase = one.changed.and_then(|at| self.purchases.get(at));
                let purchase = purchase.map(|old| {
                    (
                        old.transaction,
                        old.posted_on.to_string(),
                        old.transacted_on.map(|day| day.to_string()),
                        old.amount_minor,
                        old.description.as_str(),
                    )
                });
                (&one.record, purchase)
            })
            .collect();
        Ok(digest_of(&(account, to_add))?)
    }

    fn summary(&self, listing: &Listing<'_>) -> Option<ChangedSummary> {
        let mut summary = ChangedSummary {
            count: 0,
            replacing_adds_minor: 0,
            keeping_adds_minor: 0,
            first: Vec::new(),
        };
        for (line, purchase) in self.changed(listing) {
            // At most 5,000 amounts of 12 digits: no sum leaves an i64. Out is negative.
            let new = line.amount.minor_units;
            summary.count += 1;
            summary.replacing_adds_minor += purchase.amount_minor - new;
            summary.keeping_adds_minor -= new;
            if summary.first.len() < CHANGED_SHOWN {
                summary.first.push(ChangedEntry {
                    purchase: purchase.transaction,
                    old: Shown {
                        made_on: purchase.transacted_on,
                        cleared_on: purchase.posted_on,
                        amount_minor: purchase.amount_minor,
                        description: purchase.description.as_str().to_owned(),
                    },
                    new: Shown {
                        made_on: Some(line.made_on),
                        cleared_on: line.cleared_on,
                        amount_minor: new,
                        description: line.description.clone(),
                    },
                });
            }
        }
        (summary.count > 0).then_some(summary)
    }

    /// The lines to add as records, each into the purchase it replaces if `choice` says so.
    fn entries(self, listing: &Listing<'_>, choice: Option<ChangedLines>) -> Vec<Entry> {
        let replace = choice == Some(ChangedLines::Replace);
        let purchases = self.purchases;
        let entries = self.to_add.into_iter().filter_map(|one| {
            let line = listing.statement.lines.get(one.line)?;
            let old = one.changed.filter(|_| replace);
            Some(Entry {
                record: record_of(line, one.record),
                replaces: old
                    .and_then(|at| purchases.get(at))
                    .map(|old| old.transaction),
            })
        });
        entries.collect()
    }
}

/// A line as a provider's record. The household sees who bought it, in the memo.
fn record_of(line: &Line, provider_id: String) -> NormalizedTransaction {
    NormalizedTransaction {
        provider_id,
        posted_on: line.cleared_on,
        date_reported: true,
        transacted_on: Some(line.made_on),
        amount_minor: line.amount.minor_units,
        amount_raw: line.amount_raw.clone(),
        description: line.description.clone(),
        payee: line.merchant.clone(),
        memo: line
            .buyer
            .as_ref()
            .map(|name| format!("Purchased by {name}")),
        pending: false,
        replaces_provider_id: None,
        dating: None,
    }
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

/// Refuses an account that a bank feeds, or fed.
async fn ensure_takes_statements(tx: &mut StoreTx, account: AccountId) -> Result<(), SyncError> {
    if tx.fed_by_a_bank(account).await? {
        return Err(SyncError::Conflict(BANK_FEEDS));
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

    /// Only a person imports: never an agent token, whatever it may change.
    async fn authorize(&self, actor: &Actor) -> Result<(), SyncError> {
        if matches!(actor.via, Via::Agent { .. }) {
            return Err(SyncError::Denied(Denied {
                action: Action::ManageConnections,
                reason: DenyReason::SessionRequired,
            }));
        }
        authorize(actor, Action::WriteHousehold)?;
        authorize(actor, Action::ManageConnections)?;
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
    /// unknown account; [`SyncError::Conflict`] for one that is closed, in another currency or
    /// fed by a bank; storage failures.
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
        let mut tx = self.store.begin_read().await?;
        let (account, account_name) = match into {
            Some(Target::Account(account)) => {
                let account = tx.get_account(*account).await?;
                ensure_fits(&account, statement.currency)?;
                (Some(account.id), account.name.as_str().to_owned())
            }
            Some(Target::New { name }) => (None, name.clone()),
            None => match tx.latest_statement_account(statement.currency).await? {
                Some((account, name)) => (Some(account), name.as_str().to_owned()),
                None => (None, NEW_ACCOUNT_NAME.to_owned()),
            },
        };
        if let Some(account) = account {
            ensure_takes_statements(&mut tx, account).await?;
        }
        let worked = Worked::out(&mut tx, account, &listing).await?;
        Ok(Preview {
            plan: worked.plan(account)?,
            account,
            account_name,
            from: listing.days.0,
            until: listing.days.1,
            currency: statement.currency,
            listed: count(statement.lines.len()) + statement.not_final,
            already_there: count(worked.already_there),
            to_add: count(worked.to_add.len()),
            not_final: statement.not_final,
            looks_like_another: worked.looks_like_another,
            changed: worked.summary(&listing),
            merged_but_two: worked.merged_but_two,
        })
    }

    /// Imports a statement: adds the lines that aren't there, or answers the receipt of the
    /// import that already did. Everything is one transaction.
    ///
    /// # Errors
    ///
    /// Those of [`StatementImports::preview`]; [`ImportError::Busy`] while another import runs;
    /// [`ImportError::OperationReused`], [`ImportError::AlreadyIn`],
    /// [`ImportError::PlanChanged`] and [`ImportError::ChoiceNeeded`] as they say;
    /// [`SyncError::Invalid`] for a new account's name that can't be one;
    /// [`SyncError::Conflict`] when older imports have to be undone first.
    pub async fn import(
        &self,
        actor: &Actor,
        layout: &Layout,
        request: &ImportRequest<'_>,
    ) -> Result<Imported, ImportError> {
        self.authorize(actor).await?;
        let statement = self.read(layout, request.content).await?;
        let listing = Listing::of(&statement)?;
        let _turn = tokio::time::timeout(self.wait, self.running.lock())
            .await
            .map_err(|_| ImportError::Busy)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let target = match &request.into {
            Target::Account(account) => {
                let account = tx.get_account(*account).await?;
                ensure_fits(&account, statement.currency)?;
                Some(account)
            }
            Target::New { .. } => None,
        };
        let asked_for = target.as_ref().map(|account| account.id);
        let known = known(&mut tx, actor, request.operation, &listing, asked_for).await?;
        if let Some(import) = known {
            let receipt = receipt(&mut tx, &import).await?;
            tx.commit().await?;
            return Ok(Imported {
                receipt,
                known: true,
            });
        }
        if let Some(account) = asked_for {
            ensure_takes_statements(&mut tx, account).await?;
        }
        let worked = Worked::out(&mut tx, asked_for, &listing).await?;
        if worked.plan(asked_for)? != request.plan {
            return Err(ImportError::PlanChanged);
        }
        if request.changed.is_none() && worked.changed(&listing).next().is_some() {
            return Err(ImportError::ChoiceNeeded);
        }
        let listings = tx.count_statement_listings().await?;
        if listings + u64::from(count(statement.lines.len())) > self.most_listed {
            return Err(SyncError::Conflict(TOO_MANY).into());
        }
        let account = match (target, &request.into) {
            (Some(account), _) => account,
            (None, Target::New { name }) => {
                self.new_account(&mut tx, now, actor, name, statement.currency)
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

/// The import that answers this request already: the one this operation made, undone since or
/// not, or the active one of the same lines in the account asked for, which the operation then
/// names too.
async fn known(
    tx: &mut StoreTx,
    actor: &Actor,
    operation: StatementOperationId,
    listing: &Listing<'_>,
    asked_for: Option<AccountId>,
) -> Result<Option<StatementImportRecord>, ImportError> {
    if let Some(import) = tx.statement_operation(actor.member, operation).await? {
        let import = tx.get_statement_import(import).await?;
        if import.lines_digest != listing.digest {
            return Err(ImportError::OperationReused);
        }
        return Ok(Some(import));
    }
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
    Ok(Some(import))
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
    let entries = worked.entries(listing, request.changed);
    let Added { created, attached } = add(tx, now, &feed, account, entries).await?;

    // Read again rather than kept: what is listed is what is there.
    let records = tx.statement_records(feed.id, listing.days).await?;
    let lists: Vec<SourceRecordId> = listing
        .listed(&by_print(&records)?)
        .map(|record| record.id)
        .collect();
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
    let entry = AuditEntry {
        actor: actor.into(),
        action: "statement.import".to_owned(),
        entity_type: "statement_import".to_owned(),
        entity_id: id.to_string(),
        changes,
    };
    tx.append_audit(now, &entry).await?;
    Ok(tx.get_statement_import(id).await?)
}

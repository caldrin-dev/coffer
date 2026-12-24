//! What a file would do to an account, and the plan that says whether it still would: a digest of
//! everything a preview showed or relied on (the statement import design, §3, §5 and §7).

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU32;

use coffer_domain::ids::{AccountId, SourceRecordId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::transactions::Buyer;
use coffer_store::{AccountRecord, HeldElsewhere, StatementPurchase, StatementRecord, StoreTx};
use jiff::civil::Date;
use serde::Serialize;

use super::changed::{Alike, MOST_DAYS_APART, later, pair};
use super::types::{
    ChangedEntry, ChangedLines, ChangedSummary, Elsewhere, ImportError, Pick, Shown, Unclear,
};
use super::{count, internal};
use crate::ledger::digest_of;
use crate::statement::{Line, Print, Statement};
use crate::sync::SyncError;
use crate::sync::apply::NormalizedTransaction;
use crate::sync::apply::statements::Entry;

/// How many changed lines a preview shows.
const CHANGED_SHOWN: usize = 50;

const CROWDED: &str = "This account already holds too many entries around the days of this file. \
     Export a file of fewer days.";
const PICKS_ALONE: &str = "an entry is said to replace a purchase only when changed ones do";
const BAD_PICK: &str = "say once for each unclear entry which of the purchases shown with it, if \
     any, it replaces, and name no purchase twice";

/// The final lines of a file by their prints.
pub(super) struct Listing<'a> {
    pub(super) statement: &'a Statement,
    /// The first and last clearing date.
    pub(super) days: (Date, Date),
    pub(super) digest: [u8; 32],
    /// The positions of each print's lines, in file order.
    prints: BTreeMap<Print, Vec<usize>>,
}

impl<'a> Listing<'a> {
    pub(super) fn of(statement: &'a Statement) -> Result<Self, ImportError> {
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

    /// The ids of those of `records` that the file lists.
    pub(super) fn listed_in(
        &self,
        records: &[StatementRecord],
    ) -> Result<Vec<SourceRecordId>, ImportError> {
        let held = by_print(records)?;
        Ok(self.listed(&held).map(|record| record.id).collect())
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
pub(super) struct ToAdd {
    line: usize,
    pub(super) record: String,
    pub(super) changed: Option<usize>,
}

/// The cards besides the one a file goes to, as far as the import depends on them.
#[derive(Serialize)]
struct Beside {
    /// The card a preview proposes.
    preselected: Option<AccountId>,
    /// For a new card, those that take statements in the file's currency already: if there is
    /// another by the time of the import, it may hold these very lines.
    cards: Vec<AccountId>,
    /// How many records of the file's own lines each other card holds.
    holding: Vec<(AccountId, String, u32)>,
}

/// What a file would do to an account.
pub(super) struct Worked {
    /// The account's name, unless it is a new one.
    name: Option<String>,
    account: Option<AccountId>,
    pub(super) already_there: usize,
    /// In file order.
    pub(super) to_add: Vec<ToAdd>,
    /// The purchases around the file's days that it lists no record of.
    pub(super) purchases: Vec<StatementPurchase>,
    /// Lines, by their position in `to_add`, and purchases that nothing pairs.
    unclear: Vec<Alike>,
    pub(super) merged_but_two: Vec<TransactionId>,
    pub(super) looks_like_another: bool,
    pub(super) elsewhere: Vec<Elsewhere>,
    beside: Beside,
}

/// A purchase as a plan holds it: all that a preview says of it, and the record it shows.
#[derive(Serialize)]
struct Old<'a> {
    transaction: TransactionId,
    shown: SourceRecordId,
    posted_on: String,
    transacted_on: Option<String>,
    amount_minor: i64,
    description: &'a str,
    buyer: Option<&'a str>,
}

impl<'a> From<&'a StatementPurchase> for Old<'a> {
    fn from(one: &'a StatementPurchase) -> Self {
        Self {
            transaction: one.transaction,
            shown: one.shown,
            posted_on: one.posted_on.to_string(),
            transacted_on: one.transacted_on.map(|day| day.to_string()),
            amount_minor: one.amount_minor,
            description: one.description.as_str(),
            buyer: one.buyer.as_ref().map(Buyer::as_str),
        }
    }
}

/// What the plan is a digest of.
#[derive(Serialize)]
struct Relied<'a> {
    account: Option<AccountId>,
    name: Option<&'a str>,
    beside: &'a Beside,
    already_there: usize,
    merged_but_two: &'a [TransactionId],
    looks_like_another: bool,
    to_add: Vec<(&'a str, Option<Old<'a>>)>,
    unclear: Vec<(Vec<&'a str>, Vec<Old<'a>>)>,
}

/// How many of the file's lines each other card holds, and what the plan remembers of it.
fn elsewhere(
    held: Vec<HeldElsewhere>,
    lines: &HashMap<String, usize>,
) -> (Vec<Elsewhere>, Vec<(AccountId, String, u32)>) {
    let mut cards: Vec<Elsewhere> = Vec::new();
    let mut holding = Vec::new();
    for one in held {
        let listed = count(lines.get(&one.print).copied().unwrap_or_default());
        let also = one.records.min(listed);
        match cards.last_mut() {
            Some(card) if card.account == one.account => card.lines += also,
            _ => cards.push(Elsewhere {
                account: one.account,
                name: one.name,
                lines: also,
            }),
        }
        holding.push((one.account, one.print, one.records));
    }
    (cards, holding)
}

impl Worked {
    /// Reads `account`, or takes a new one's nothing, and changes nothing. It is refused if there
    /// are more than `most` entries to compare the file with.
    pub(super) async fn out(
        tx: &mut StoreTx,
        account: Option<&AccountRecord>,
        currency: Currency,
        listing: &Listing<'_>,
        most: u32,
    ) -> Result<Self, ImportError> {
        let (from, until) = listing.days;
        let id = account.map(|account| account.id);
        let mut records = Vec::new();
        let mut purchases = Vec::new();
        if let Some(id) = id
            && let Some(feed) = tx.statement_feed(id).await?
        {
            let around = (later(from, -MOST_DAYS_APART), later(until, MOST_DAYS_APART));
            let days = listing.days;
            let crowded = tx.statement_period_exceeds(id, feed.id, days, around, most);
            if crowded.await? {
                return Err(SyncError::Conflict(CROWDED).into());
            }
            records = tx.statement_records(feed.id, days).await?;
            purchases = tx.statement_purchases(id, feed.id, around).await?;
        }
        let lines = listing.prints.iter();
        let lines: HashMap<String, usize> = lines
            .map(|(print, its)| (key_of(*print), its.len()))
            .collect();
        let prints: Vec<String> = lines.keys().cloned().collect();
        let held = tx.statement_lines_elsewhere(currency, id, &prints).await?;
        let (elsewhere, holding) = elsewhere(held, &lines);
        let beside = Beside {
            preselected: tx.latest_statement_account(currency).await?,
            cards: match id {
                Some(_) => Vec::new(),
                None => tx.statement_accounts(currency).await?,
            },
            holding,
        };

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
        for (one, pair) in to_add.iter_mut().zip(pairs.of) {
            one.changed = pair;
        }
        let already_there = listed.values().sum();
        let merged = listed.iter().filter(|(_, records)| **records > 1);
        Ok(Self {
            name: account.map(|account| account.name.as_str().to_owned()),
            account: id,
            already_there,
            to_add,
            purchases,
            unclear: pairs.unclear,
            merged_but_two: merged.map(|(transaction, _)| *transaction).collect(),
            looks_like_another: !records.is_empty() && already_there == 0,
            elsewhere,
            beside,
        })
    }

    /// The records of an unclear set's lines, and its purchases.
    fn unclear_set<'s>(&'s self, alike: &'s Alike) -> (Vec<&'s ToAdd>, Vec<&'s StatementPurchase>) {
        let lines = alike.lines.iter().filter_map(|at| self.to_add.get(*at));
        let purchases = alike.purchases.iter();
        let purchases = purchases.filter_map(|at| self.purchases.get(*at));
        (lines.collect(), purchases.collect())
    }

    /// The same as long as an import would do what the preview said, for the same reasons.
    pub(super) fn plan(&self) -> Result<String, ImportError> {
        let to_add = self.to_add.iter().map(|one| {
            let old = one.changed.and_then(|at| self.purchases.get(at));
            (one.record.as_str(), old.map(Old::from))
        });
        let unclear = self.unclear.iter().map(|alike| {
            let (lines, purchases) = self.unclear_set(alike);
            let lines = lines.into_iter().map(|one| one.record.as_str());
            let purchases = purchases.into_iter().map(Old::from);
            (lines.collect(), purchases.collect())
        });
        Ok(digest_of(&Relied {
            account: self.account,
            name: self.name.as_deref(),
            beside: &self.beside,
            already_there: self.already_there,
            merged_but_two: &self.merged_but_two,
            looks_like_another: self.looks_like_another,
            to_add: to_add.collect(),
            unclear: unclear.collect(),
        })?)
    }

    /// Takes what the person said of the lines that look like changed versions.
    pub(super) fn settle(
        &mut self,
        choice: Option<ChangedLines>,
        picks: &[Pick],
    ) -> Result<(), ImportError> {
        let changed = self.to_add.iter().any(|one| one.changed.is_some());
        if choice.is_none() && (changed || !self.unclear.is_empty()) {
            return Err(ImportError::ChoiceNeeded);
        }
        if choice != Some(ChangedLines::Replace) {
            return if picks.is_empty() {
                Ok(())
            } else {
                Err(SyncError::Invalid(PICKS_ALONE).into())
            };
        }
        let mut entries: HashMap<&str, (usize, usize)> = HashMap::new();
        let mut offered: HashMap<TransactionId, (usize, usize)> = HashMap::new();
        for (set, alike) in self.unclear.iter().enumerate() {
            for &at in &alike.lines {
                if let Some(one) = self.to_add.get(at) {
                    entries.insert(&one.record, (set, at));
                }
            }
            for &at in &alike.purchases {
                if let Some(one) = self.purchases.get(at) {
                    offered.insert(one.transaction, (set, at));
                }
            }
        }
        let bad = || ImportError::from(SyncError::Invalid(BAD_PICK));
        let mut chosen = Vec::new();
        for pick in picks {
            let (set, line) = entries.remove(pick.entry.as_str()).ok_or_else(bad)?;
            if let Some(purchase) = pick.replaces {
                let (its, purchase) = offered.remove(&purchase).ok_or_else(bad)?;
                if its != set {
                    return Err(bad());
                }
                chosen.push((line, purchase));
            }
        }
        if !entries.is_empty() {
            return Err(ImportError::PicksNeeded);
        }
        for (line, purchase) in chosen {
            if let Some(one) = self.to_add.get_mut(line) {
                one.changed = Some(purchase);
            }
        }
        Ok(())
    }

    /// What a preview says of the lines that look like changed versions, if there are any.
    pub(super) fn summary(&self, listing: &Listing<'_>) -> Option<ChangedSummary> {
        let line_of = |one: &ToAdd| listing.statement.lines.get(one.line);
        let mut summary = ChangedSummary {
            count: 0,
            replacing_adds_minor: 0,
            keeping_adds_minor: 0,
            first: Vec::new(),
            unclear: Vec::new(),
        };
        for one in &self.to_add {
            let purchase = one.changed.and_then(|at| self.purchases.get(at));
            let (Some(line), Some(purchase)) = (line_of(one), purchase) else {
                continue;
            };
            // At most 5,000 amounts of 12 digits: no sum leaves an i64. Out is negative.
            let new = line.amount.minor_units;
            summary.count += 1;
            summary.replacing_adds_minor += purchase.amount_minor - new;
            summary.keeping_adds_minor -= new;
            if summary.first.len() < CHANGED_SHOWN {
                summary.first.push(ChangedEntry {
                    purchase: purchase.transaction,
                    old: purchase.into(),
                    new: line.into(),
                });
            }
        }
        for alike in &self.unclear {
            let (lines, purchases) = self.unclear_set(alike);
            let entries = lines
                .into_iter()
                .filter_map(|one| Some((one.record.clone(), line_of(one)?.into())));
            let purchases = purchases.into_iter();
            summary.unclear.push(Unclear {
                entries: entries.collect(),
                purchases: purchases.map(|one| (one.transaction, one.into())).collect(),
            });
        }
        (summary.count > 0 || !summary.unclear.is_empty()).then_some(summary)
    }

    /// The lines to add as records, each into the purchase it replaces if `choice` says so.
    pub(super) fn entries(self, listing: &Listing<'_>, choice: Option<ChangedLines>) -> Vec<Entry> {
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

impl From<&Line> for Shown {
    fn from(line: &Line) -> Self {
        Self {
            made_on: Some(line.made_on),
            cleared_on: line.cleared_on,
            amount_minor: line.amount.minor_units,
            description: line.description.clone(),
            buyer: line.buyer.clone(),
        }
    }
}

impl From<&StatementPurchase> for Shown {
    fn from(purchase: &StatementPurchase) -> Self {
        Self {
            made_on: purchase.transacted_on,
            cleared_on: purchase.posted_on,
            amount_minor: purchase.amount_minor,
            description: purchase.description.as_str().to_owned(),
            buyer: purchase.buyer.as_ref().map(|one| one.as_str().to_owned()),
        }
    }
}

/// A line as a provider's record.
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
        memo: None,
        buyer: line.buyer.as_deref().and_then(Buyer::from_provider),
        pending: false,
        replaces_provider_id: None,
        dating: None,
    }
}

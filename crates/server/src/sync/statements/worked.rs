//! What a file would do to an account, and the plan that says whether it still would: a digest of
//! the whole preview and of all that the result depends on (the statement import design, §3, §5
//! and §7).

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU32;

use coffer_domain::accounts::AccountName;
use coffer_domain::ids::{AccountId, SourceRecordId, TransactionId};
use coffer_domain::transactions::Buyer;
use coffer_store::{AccountRecord, HeldElsewhere, StatementPurchase, StatementRecord, StoreTx};
use jiff::civil::Date;
use serde::Serialize;

use super::changed::{MOST_DAYS_APART, Resembles, Texts, compare, later};
use super::types::{
    ChangedEntry, ChangedLines, ChangedSummary, Elsewhere, ImportError, Preview, Shown,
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
const CROWDED_ELSEWHERE: &str = "Other cards already hold too many of the entries of this file. \
     Export a file of fewer days.";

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

    /// Its lines that `held` doesn't have, in file order, each with the id of its record.
    fn missing(&self, held: &Held<'_>) -> Result<Vec<(usize, String)>, ImportError> {
        let mut missing = Vec::new();
        for (print, lines) in &self.prints {
            let numbers = held.get(&key_of(*print));
            let mut last = numbers
                .and_then(BTreeMap::last_key_value)
                .map_or(0, |(number, _)| *number);
            for line in lines.iter().skip(numbers.map_or(0, BTreeMap::len)) {
                let number = NonZeroU32::MIN.checked_add(last);
                let number = number.ok_or_else(|| internal("too many records of one print"))?;
                last = number.get();
                missing.push((*line, print.record_id(number)));
            }
        }
        missing.sort_unstable_by_key(|(line, _)| *line);
        Ok(missing)
    }

    /// What each of `missing` may be among `purchases`, given the records `held` around its days.
    fn compared(
        &self,
        missing: &[(usize, String)],
        purchases: &[StatementPurchase],
        held: &Held<'_>,
    ) -> Vec<Resembles> {
        let mut texts = Texts::default();
        let lines = missing.iter().filter_map(|(at, _)| {
            let line = self.statement.lines.get(*at)?;
            let twins = self.prints.get(&line.print()).map_or(0, Vec::len);
            Some(texts.line(line, twins == 1))
        });
        let lines: Vec<_> = lines.collect();
        let alone = held.values().filter(|records| records.len() == 1);
        let alone = alone.flat_map(BTreeMap::values).map(|record| record.id);
        let alone: std::collections::HashSet<SourceRecordId> = alone.collect();
        let purchases = purchases
            .iter()
            .map(|one| texts.purchase(one, self.days, alone.contains(&one.shown)));
        let purchases: Vec<_> = purchases.collect();
        compare(&lines, &purchases)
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

/// A line to add: its position, its record's id and what it may be, by the positions in
/// [`Worked::purchases`].
pub(super) struct ToAdd {
    line: usize,
    pub(super) record: String,
    resembles: Resembles,
}

/// What a file would do to an account.
pub(super) struct Worked {
    /// All that a person is shown, but for the plan.
    pub(super) preview: Preview,
    /// In file order.
    pub(super) to_add: Vec<ToAdd>,
    /// The purchases around the file's days that it lists no record of.
    purchases: Vec<StatementPurchase>,
    /// The card that is proposed when nobody chose one.
    preselected: Option<AccountId>,
    /// For a new card, those that take statements in the file's currency already: if there is
    /// another by the time of the import, it may hold these very lines.
    cards: Vec<AccountId>,
}

/// Who said where the file goes.
#[derive(Serialize)]
enum Destination {
    Chosen,
    /// Nobody: the card that takes statements was proposed, or a new one without any.
    Proposed(Option<AccountId>),
}

/// What a plan is a digest of. The preview is in it whole, so what it shows can't be left out.
#[derive(Serialize)]
struct Plan<'a> {
    preview: &'a Preview,
    lines: &'a [u8; 32],
    destination: Destination,
    cards: &'a [AccountId],
    to_add: Vec<PlannedLine<'a>>,
}

/// A record says all that a purchase shows of it, so the ones shown stand for that.
#[derive(Serialize)]
struct PlannedLine<'a> {
    record: &'a str,
    replaces: Option<(TransactionId, SourceRecordId)>,
    checked_with: Vec<TransactionId>,
}

/// How many of the file's lines each other card holds.
fn elsewhere(held: Vec<HeldElsewhere>, lines: &HashMap<String, usize>) -> Vec<Elsewhere> {
    let mut cards: Vec<Elsewhere> = Vec::new();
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
    }
    cards
}

impl Worked {
    /// Reads `account`, or takes a new one's nothing, which is called `name`, and changes
    /// nothing. It is refused if there are more than `most` entries to compare the file with.
    pub(super) async fn out(
        tx: &mut StoreTx,
        account: Option<&AccountRecord>,
        name: &AccountName,
        listing: &Listing<'_>,
        most: u32,
    ) -> Result<Self, ImportError> {
        let currency = listing.statement.currency;
        let (from, until) = listing.days;
        let id = account.map(|account| account.id);
        let mut records = Vec::new();
        let mut purchases = Vec::new();
        if let Some(id) = id {
            let around = (later(from, -MOST_DAYS_APART), later(until, MOST_DAYS_APART));
            if tx.statement_period_exceeds(id, around, most).await? {
                return Err(SyncError::Conflict(CROWDED).into());
            }
            if let Some(feed) = tx.statement_feed(id).await? {
                records = tx.statement_records(feed.id, around).await?;
                purchases = tx.statement_purchases(id, feed.id, around).await?;
            }
        }
        let lines = listing.prints.iter();
        let lines: HashMap<String, usize> = lines
            .map(|(print, its)| (key_of(*print), its.len()))
            .collect();
        let prints: Vec<String> = lines.keys().cloned().collect();
        let others = tx.statement_lines_elsewhere(currency, id, &prints, most);
        let others = others.await?;
        let others = others.ok_or(SyncError::Conflict(CROWDED_ELSEWHERE))?;

        let held = by_print(&records)?;
        let mut listed: BTreeMap<TransactionId, usize> = BTreeMap::new();
        for record in listing.listed(&held) {
            *listed.entry(record.transaction).or_default() += 1;
        }
        purchases.retain(|one| !listed.contains_key(&one.transaction));
        let missing = listing.missing(&held)?;
        let resembles = listing.compared(&missing, &purchases, &held);
        let to_add: Vec<ToAdd> = missing
            .into_iter()
            .zip(resembles)
            .map(|((line, record), resembles)| ToAdd {
                line,
                record,
                resembles,
            })
            .collect();
        let to_check = to_add
            .iter()
            .filter(|one| matches!(one.resembles, Resembles::AnyOf(_)));
        let on_its_days = |one: &StatementPurchase| (from..=until).contains(&one.posted_on);
        let merged = listed.iter().filter(|(_, records)| **records > 1);
        let statement = listing.statement;
        Ok(Self {
            preview: Preview {
                plan: String::new(),
                account: id,
                account_name: name.as_str().to_owned(),
                from,
                until,
                currency,
                listed: count(statement.lines.len()) + statement.not_final,
                already_there: count(listed.values().sum()),
                to_add: count(to_add.len()),
                to_check: count(to_check.count()),
                not_final: statement.not_final,
                looks_like_another: listed.is_empty() && purchases.iter().any(on_its_days),
                merged_but_two: merged.map(|(transaction, _)| *transaction).collect(),
                changed: summary(listing, &to_add, &purchases),
                elsewhere: elsewhere(others, &lines),
            },
            to_add,
            purchases,
            preselected: tx.latest_statement_account(currency).await?,
            cards: match id {
                Some(_) => Vec::new(),
                None => tx.statement_accounts(currency).await?,
            },
        })
    }

    /// The same as long as an import would do what the preview said, for the same reasons.
    /// `chosen` says whether the person chose where the file goes.
    pub(super) fn plan(&self, listing: &Listing<'_>, chosen: bool) -> Result<String, ImportError> {
        let id = |at: &usize| self.purchases.get(*at).map(|one| one.transaction);
        let to_add = self.to_add.iter().map(|one| {
            let replaces = self.replaces(one, Some(ChangedLines::Replace));
            PlannedLine {
                record: &one.record,
                replaces: replaces.map(|old| (old.transaction, old.shown)),
                checked_with: match &one.resembles {
                    Resembles::AnyOf(any) => any.iter().filter_map(id).collect(),
                    _ => Vec::new(),
                },
            }
        });
        Ok(digest_of(&Plan {
            preview: &self.preview,
            lines: &listing.digest,
            destination: if chosen {
                Destination::Chosen
            } else {
                Destination::Proposed(self.preselected)
            },
            cards: &self.cards,
            to_add: to_add.collect(),
        })?)
    }

    /// The purchase that `one` replaces, if `choice` says so.
    pub(super) fn replaces(
        &self,
        one: &ToAdd,
        choice: Option<ChangedLines>,
    ) -> Option<&StatementPurchase> {
        match one.resembles {
            Resembles::Only(at) if choice == Some(ChangedLines::Replace) => self.purchases.get(at),
            _ => None,
        }
    }

    /// The lines to add as records, each into the purchase it replaces if `choice` says so, or
    /// to be checked with those it may be.
    pub(super) fn entries(
        &self,
        listing: &Listing<'_>,
        choice: Option<ChangedLines>,
    ) -> Vec<Entry> {
        let id = |at: &usize| self.purchases.get(*at).map(|one| one.transaction);
        let entries = self.to_add.iter().filter_map(|one| {
            let line = listing.statement.lines.get(one.line)?;
            Some(Entry {
                record: record_of(line, one.record.clone()),
                replaces: self.replaces(one, choice).map(|old| old.transaction),
                may_be: match &one.resembles {
                    Resembles::AnyOf(any) => any.iter().filter_map(id).collect(),
                    _ => Vec::new(),
                },
            })
        });
        entries.collect()
    }
}

/// What a preview says of the lines that can replace a purchase, if there are any.
fn summary(
    listing: &Listing<'_>,
    to_add: &[ToAdd],
    purchases: &[StatementPurchase],
) -> Option<ChangedSummary> {
    let mut summary = ChangedSummary {
        count: 0,
        replacing_adds_minor: 0,
        keeping_adds_minor: 0,
        first: Vec::new(),
    };
    for one in to_add {
        let Resembles::Only(at) = one.resembles else {
            continue;
        };
        let line = listing.statement.lines.get(one.line);
        let (Some(line), Some(purchase)) = (line, purchases.get(at)) else {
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
    (summary.count > 0).then_some(summary)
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

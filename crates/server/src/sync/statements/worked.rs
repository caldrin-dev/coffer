//! What a file would do to an account, and the plan that says whether it still would: a digest of
//! the whole preview and of all that the result depends on (the statement import design, §3, §5
//! and §7).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZeroU32;

use coffer_domain::accounts::AccountName;
use coffer_domain::bills::PaymentWords;
use coffer_domain::ids::{AccountId, SourceRecordId, TransactionId};
use coffer_domain::transactions::{Buyer, Description};
use coffer_store::{AccountRecord, HeldElsewhere, StatementPurchase, StatementRecord, StoreTx};
use jiff::civil::Date;
use serde::Serialize;

use super::resembling::{MOST_DAYS_APART, around, later, resembling};
use super::standing::{Held, Lines, Standing, by_print, records_for};
use super::types::{Elsewhere, ImportError, NotListed, Preview};
use super::{count, internal};
use crate::ledger::digest_of;
use crate::statement::{Line, Print, Statement};
use crate::sync::SyncError;
use crate::sync::apply::NormalizedTransaction;
use crate::sync::apply::statements::{Entry, entered_alike};

const CROWDED: &str = "This account already holds too many entries around the days of this file. \
     Export a file of fewer days.";
const CROWDED_ELSEWHERE: &str = "Other cards already hold too many of the entries of this file. \
     Export a file of fewer days.";

/// How many of the purchases that a file doesn't list are named, as many as a file has lines at
/// most. They are counted whole.
const MOST_NAMED: usize = 5_000;

/// The part of a record's id that names its print.
fn key_of(print: Print) -> String {
    let mut id = print.record_id(NonZeroU32::MIN);
    let end = id.rfind(':').unwrap_or(id.len());
    id.truncate(end);
    id
}

/// The days that a file covers (the design, §5.3).
pub(super) struct Covered {
    made: (Date, Date),
    cleared: (Date, Date),
    /// The lines it adds, by the day they were made and whether they are money out: the days that
    /// those of a name cleared on.
    added: HashMap<(Date, bool), HashMap<Name, BTreeSet<Date>>>,
}

/// What two purchases of one shop have in common.
#[derive(PartialEq, Eq, Hash)]
enum Name {
    /// A word of the description that may name who was paid, as the names of bills read it.
    Word(String),
    /// The whole description, as a print takes it: `H&M` has no such word.
    Whole(String),
}

impl Name {
    fn all_of(description: &Description) -> Vec<Self> {
        let words = PaymentWords::new(None, Some(description.as_str()));
        let words = words.names().map(|word| Self::Word(word.to_owned()));
        let whole = Self::Whole(Print::normalized(description.as_str()));
        words.chain([whole]).collect()
    }
}

/// A line that a file adds, as it is stored.
pub(super) struct Added {
    pub(super) made_on: Date,
    pub(super) cleared_on: Date,
    pub(super) amount_minor: i64,
    pub(super) description: Description,
}

impl Covered {
    /// `lines` are the days each line was made and cleared on, `those_added` the lines that
    /// weren't there. `None` for a file without a line.
    pub(super) fn by(
        lines: impl Iterator<Item = (Date, Date)> + Clone,
        those_added: impl Iterator<Item = Added>,
    ) -> Option<Self> {
        let made = lines.clone().map(|(made, _)| made);
        let cleared = lines.map(|(_, cleared)| cleared);
        let mut added: HashMap<_, HashMap<Name, BTreeSet<Date>>> = HashMap::new();
        for one in those_added {
            let by_name = added.entry((one.made_on, one.amount_minor < 0));
            let by_name = by_name.or_default();
            for name in Name::all_of(&one.description) {
                by_name.entry(name).or_default().insert(one.cleared_on);
            }
        }
        Some(Self {
            made: made.clone().min().zip(made.max())?,
            cleared: cleared.clone().min().zip(cleared.max())?,
            added,
        })
    }

    /// Whether a file of these days had a reason to list `purchase`: always between its first
    /// and last days, but on one of those only if the file adds a line made the same day. A
    /// file may have been exported in the middle of its last day, and one of a month by the day
    /// made has lines that cleared in the next month, where others do too.
    ///
    /// Outside its days, a line it adds may still be what `purchase` became, if that was made the
    /// same day, cleared at most [`MOST_DAYS_APART`] days from it and shares a [`Name`] with it:
    /// both count until somebody looks, so it is told too. Without the name, two purchases of
    /// one day that cleared in two months would be told of at each month's end.
    fn has(&self, purchase: &StatementPurchase) -> bool {
        // Every statement record has the day it was made.
        let made_on = purchase.transacted_on.unwrap_or(purchase.posted_on);
        let days = [(made_on, self.made), (purchase.posted_on, self.cleared)];
        let mut each = days.iter();
        if each.all(|(day, (first, last))| first < day && day < last) {
            return true;
        }
        let Some(by_name) = self.added.get(&(made_on, purchase.amount_minor < 0)) else {
            return false;
        };
        let within = days
            .iter()
            .all(|(day, (first, last))| first <= day && day <= last);
        if within {
            return true;
        }
        let near = later(purchase.posted_on, -MOST_DAYS_APART)
            ..=later(purchase.posted_on, MOST_DAYS_APART);
        let names = Name::all_of(&purchase.description);
        let mut alike = names.iter().filter_map(|name| by_name.get(name));
        alike.any(|cleared| cleared.range(near.clone()).next().is_some())
    }

    /// Those of `purchases`, all of earlier statements, on days it covers that the file doesn't
    /// list, neither as they are nor as they were.
    pub(super) fn not_listed(
        &self,
        purchases: &[StatementPurchase],
        standing: &Standing,
    ) -> NotListed {
        let missing = purchases.iter();
        let missing = missing.filter(|one| self.has(one) && !standing.lists(one.transaction));
        let mut purchases: Vec<_> = missing.map(|one| one.transaction).collect();
        let count = count(purchases.len());
        purchases.truncate(MOST_NAMED);
        NotListed { count, purchases }
    }
}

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

    /// The ids of those of `records` that an import of the file lists: for each print, as many of
    /// the lowest-numbered as it has lines, whichever purchases hold them (the design, §3).
    pub(super) fn listed_in(&self, records: &[StatementRecord]) -> Vec<SourceRecordId> {
        let held = by_print(records);
        let mut listed = Vec::new();
        for (print, lines) in &self.prints {
            let records = held.get(key_of(*print).as_str()).into_iter();
            let records = records.flat_map(BTreeMap::values);
            listed.extend(records.take(lines.len()).map(|record| record.id));
        }
        listed
    }

    /// How many lines it has of each print.
    pub(super) fn lines(&self) -> Lines {
        let prints = self.prints.iter();
        prints
            .map(|(print, its)| (key_of(*print), its.len()))
            .collect()
    }

    /// Its lines that `held` doesn't have, in file order, each with the id of its record.
    fn missing(&self, held: &Held<'_>) -> Result<Vec<(&'a Line, String)>, ImportError> {
        let mut missing = Vec::new();
        for (print, lines) in &self.prints {
            let numbers = held.get(key_of(*print).as_str());
            let mut last = numbers
                .and_then(BTreeMap::last_key_value)
                .map_or(0, |(number, _)| *number);
            for position in lines.iter().skip(numbers.map_or(0, BTreeMap::len)) {
                let number = NonZeroU32::MIN.checked_add(last);
                let number = number.ok_or_else(|| internal("too many records of one print"))?;
                last = number.get();
                let line = self.statement.lines.get(*position);
                let line = line.ok_or_else(|| internal("a print of no line"))?;
                missing.push((*position, line, print.record_id(number)));
            }
        }
        missing.sort_unstable_by_key(|(position, ..)| *position);
        let missing = missing.into_iter().map(|(_, line, id)| (line, id));
        Ok(missing.collect())
    }
}

/// What a file would do to an account.
pub(super) struct Worked<'a> {
    /// All that a person is shown, but for the plan.
    pub(super) preview: Preview,
    /// In file order.
    to_add: Vec<ToAdd<'a>>,
    /// The records that the lines already there stand for, each with the purchase that holds it,
    /// in id order: a merge may move a line to an equal purchase and leave every count as it was.
    stand_for: BTreeMap<SourceRecordId, TransactionId>,
    /// The card that is proposed when nobody chose one.
    preselected: Option<AccountId>,
    /// For a new card, those that take statements in the file's currency already: if there is
    /// another by the time of the import, it may hold these very lines.
    cards: Vec<AccountId>,
}

/// A line to add, with all of it that is stored.
#[derive(Serialize)]
struct ToAdd<'a> {
    line: &'a Line,
    /// The id of its record.
    record: String,
    /// The purchases of earlier statements that a person is to check it with.
    may_be: Vec<TransactionId>,
    /// The one entered by hand that they are.
    entered: Option<TransactionId>,
}

impl ToAdd<'_> {
    fn is_to_check(&self) -> bool {
        !self.may_be.is_empty() || self.entered.is_some()
    }
}

/// Who said where the file goes.
#[derive(Serialize)]
enum Destination {
    Chosen,
    /// Nobody: the card that takes statements was proposed, or a new one without any.
    Proposed(Option<AccountId>),
}

/// What a plan is a digest of. The preview is in it whole, so what it shows can't be left out,
/// and so are the lines: all of them by the digest of their prints, those to add as they are.
#[derive(Serialize)]
struct Plan<'a> {
    preview: &'a Preview,
    lines: &'a [u8; 32],
    destination: Destination,
    cards: &'a [AccountId],
    stand_for: &'a BTreeMap<SourceRecordId, TransactionId>,
    to_add: &'a [ToAdd<'a>],
}

/// How many of the file's lines each other card holds.
fn elsewhere(held: Vec<HeldElsewhere>, lines: &Lines) -> Vec<Elsewhere> {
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

impl<'a> Worked<'a> {
    /// Reads `account`, or takes a new one's nothing, which is called `name`, and changes
    /// nothing. It is refused if there are more than `most` entries to compare the file with.
    pub(super) async fn out(
        tx: &mut StoreTx,
        account: Option<&AccountRecord>,
        name: &AccountName,
        listing: &Listing<'a>,
        most: u32,
    ) -> Result<Self, ImportError> {
        let currency = listing.statement.currency;
        let (from, until) = listing.days;
        let id = account.map(|account| account.id);
        let mut records = Vec::new();
        let mut purchases = Vec::new();
        let mut stood_for = Vec::new();
        if let Some(id) = id {
            let around = around(listing.days);
            if tx.statement_period_exceeds(id, around, most).await? {
                return Err(SyncError::Conflict(CROWDED).into());
            }
            if let Some(feed) = tx.statement_feed(id).await? {
                records = tx.statement_records(feed.id, around).await?;
                purchases = tx.statement_purchases(id, feed.id, around).await?;
            }
            // Its receipt goes by what its lines stood for, and so does the preview.
            let known = tx.active_statement_import(&listing.digest).await?;
            if let Some(import) = known.filter(|import| import.account == id) {
                stood_for = tx.statement_import_lines(import.id).await?;
            }
        }
        let lines = listing.lines();
        let prints: Vec<String> = lines.keys().cloned().collect();
        let others = tx.statement_lines_elsewhere(currency, id, &prints, most);
        let others = others.await?;
        let others = others.ok_or(SyncError::Conflict(CROWDED_ELSEWHERE))?;

        let held = by_print(&records);
        let stood_for: Vec<&StatementRecord> = if stood_for.is_empty() {
            records_for(&lines, &held)
        } else {
            stood_for.iter().map(|line| &line.record).collect()
        };
        let stand_for = stood_for.iter().map(|one| (one.id, one.transaction));
        let stand_for = stand_for.collect();
        let standing = Standing::by(stood_for);
        let missing = listing.missing(&held)?;
        let new: Vec<&Line> = missing.iter().map(|(line, _)| *line).collect();
        let statement = listing.statement;
        let covered = Covered::by(
            statement
                .lines
                .iter()
                .map(|one| (one.made_on, one.cleared_on)),
            new.iter().map(|one| Added {
                made_on: one.made_on,
                cleared_on: one.cleared_on,
                amount_minor: one.amount.minor_units,
                description: Description::from_provider(&one.description),
            }),
        );
        let not_listed = covered.map(|days| days.not_listed(&purchases, &standing));
        purchases.retain(|one| !standing.shows(one.transaction));
        let may_be = resembling(&new, &purchases, listing.days);
        let entered = match id {
            Some(id) => entered_alike(tx, id, &new).await?,
            None => vec![None; new.len()],
        };
        let to_add = missing.into_iter().zip(may_be).zip(entered);
        let to_add = to_add.map(|(((line, record), may_be), entered)| ToAdd {
            line,
            record,
            may_be,
            entered,
        });
        let to_add: Vec<ToAdd<'a>> = to_add.collect();
        let to_check = to_add.iter().filter(|one| one.is_to_check()).count();
        let on_its_days = |one: &StatementPurchase| (from..=until).contains(&one.posted_on);
        Ok(Self {
            preview: Preview {
                plan: String::new(),
                account: id,
                account_name: name.as_str().to_owned(),
                from,
                until,
                currency,
                listed: count(statement.lines.len()) + statement.not_final,
                already_there: count(standing.lines()),
                to_add: count(to_add.len()),
                to_check: count(to_check),
                not_final: statement.not_final,
                looks_like_another: standing.is_empty() && purchases.iter().any(on_its_days),
                merged_but_two: standing.merged_but_two(),
                listed_as_before: standing.listed_as_before(),
                not_listed: not_listed.unwrap_or_default(),
                elsewhere: elsewhere(others, &lines),
            },
            to_add,
            stand_for,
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
        Ok(digest_of(&Plan {
            preview: &self.preview,
            lines: &listing.digest,
            destination: if chosen {
                Destination::Chosen
            } else {
                Destination::Proposed(self.preselected)
            },
            cards: &self.cards,
            stand_for: &self.stand_for,
            to_add: &self.to_add,
        })?)
    }

    /// The lines to add as records, each to be checked with those it may be.
    pub(super) fn entries(&self) -> Vec<Entry> {
        let entries = self.to_add.iter().map(|one| Entry {
            record: record_of(one.line, one.record.clone()),
            may_be: one.may_be.iter().copied().chain(one.entered).collect(),
        });
        entries.collect()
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

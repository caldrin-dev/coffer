//! What a provider reports of the ledger on a given day: every record of its window,
//! pending ones included, in the provider's own ids, signs and words.

use std::collections::BTreeSet;

use coffer_domain::accounts::AccountKind;
use coffer_domain::money::DecimalAmount;
use coffer_server::sync::apply::Coverage;
use coffer_server::sync::provider::{
    FetchResult, ProviderAccountData, ProviderBalance, ProviderTransaction,
};
use jiff::ToSpan as _;
use jiff::civil::{Date, date};

use super::model::{Acct, Entry, FIRST_SYNC, Household, Pending, TODAY};

/// The days a sync runs after the first one: each month's last day, so that net worth at a
/// month's end is that day's, and one to three irregular days between, some of them one
/// after the other, so that a purchase is seen pending twice, once or never.
pub(super) fn sync_days() -> Vec<Date> {
    const BETWEEN: [&[i8]; 4] = [&[9, 10], &[14], &[16, 17], &[21]];
    let mut days = BTreeSet::from([TODAY]);
    let mut month = date(2024, 2, 1);
    while month <= TODAY {
        let place = usize::from(month.month().unsigned_abs()) % BETWEEN.len();
        let between = BETWEEN[place].iter().map(|&day| i64::from(day) - 1);
        days.extend(between.map(|after| month + after.days()));
        days.insert(month.last_of_month());
        month += 1.month();
    }
    days.into_iter()
        .filter(|day| *day > FIRST_SYNC && *day <= TODAY)
        .collect()
}

/// Minor units as a bank writes them.
fn written(minor_units: i64) -> String {
    let sign = if minor_units < 0 { "-" } else { "" };
    let size = minor_units.abs();
    format!("{sign}{}.{:02}", size / 100, size % 100)
}

fn record(id: String, posted_on: Date, amount: i64, text: &str) -> ProviderTransaction {
    ProviderTransaction {
        provider_id: id,
        posted_on: Some(posted_on),
        transacted_on: None,
        amount: DecimalAmount::parse(&written(amount)).unwrap(),
        amount_raw: written(amount),
        description: text.to_owned(),
        payee: None,
        memo: None,
        pending: false,
        replaces_provider_id: None,
        instants: None,
    }
}

/// The provider's id of an entry's record: the pending one may have its own.
fn record_id(prefix: &str, entry: &Entry, pending: bool) -> String {
    let own = matches!(entry.pending, Pending::OtherId { .. });
    let suffix = if pending && own { "-hold" } else { "" };
    format!("{prefix}-{}{suffix}", entry.seq)
}

fn entry_record(prefix: &str, entry: &Entry, day: Date) -> Option<ProviderTransaction> {
    let pending = entry.pending_amount(day);
    if entry.posted > day && pending.is_none() {
        return None;
    }
    let id = record_id(prefix, entry, pending.is_some());
    let on = if pending.is_some() {
        entry.made
    } else {
        entry.posted
    };
    let mut found = record(id, on, pending.unwrap_or(entry.amount), &entry.text);
    found.pending = pending.is_some();
    found.transacted_on = (entry.pending != Pending::Never).then_some(entry.made);
    Some(found)
}

fn account_data(
    home: &Household,
    account: Acct,
    id: String,
    day: Date,
    transactions: Vec<ProviderTransaction>,
) -> ProviderAccountData {
    let balance = DecimalAmount::parse(&written(home.balance(account, day))).unwrap();
    ProviderAccountData {
        provider_account_id: id,
        name: account.name().to_uppercase(),
        institution: Some("Example Community Bank".into()),
        currency: account.currency().into(),
        kind_hint: None::<AccountKind>,
        balance: Some(ProviderBalance::of_day(day, balance)),
        transactions,
        removed: Vec::new(),
        coverage: Coverage::Delta,
        error: None,
        unusable: Vec::new(),
    }
}

fn fetched(accounts: Vec<ProviderAccountData>) -> FetchResult {
    FetchResult {
        accounts,
        connection_errors: Vec::new(),
        skipped: 0,
        cursor: None,
    }
}

/// The first provider's answer on `day` for the window from `start`: every record of
/// `accounts` dated in it, whether reported before or not.
pub(super) fn window(home: &Household, accounts: &[Acct], start: Date, day: Date) -> FetchResult {
    let of = |account: Acct| {
        let mut records: Vec<_> = home
            .entries
            .iter()
            .filter(|entry| entry.account == account && entry.made <= day)
            .filter_map(|entry| entry_record("t", entry, day))
            .collect();
        for (place, void) in home.voids.iter().enumerate() {
            if void.account == account && void.made <= day && day < void.gone {
                let id = format!("void-{place}");
                let mut held = record(id, void.made, void.amount, &void.text);
                held.pending = true;
                records.push(held);
            }
        }
        records.retain(|record| record.posted_on.unwrap() >= start);
        records.sort_by_key(|record| record.posted_on);
        let mut data = account_data(home, account, account.name().to_owned(), day, records);
        data.coverage = Coverage::Window { start };
        data
    };
    fetched(accounts.iter().map(|&account| of(account)).collect())
}

/// How many days back the second provider's first answer goes.
pub(super) const HISTORY: i64 = 80;

/// The second provider's answer on `day`: what changed since `last`, or its [`HISTORY`] the
/// first time. It has its own ids, writes money out as positive, cleans up
/// descriptions, and says which pending record a posted one replaces.
pub(super) fn changes(
    home: &Household,
    accounts: &[Acct],
    last: Option<Date>,
    day: Date,
) -> FetchResult {
    let of = |account: Acct| {
        let mut records = Vec::new();
        let mut removed = Vec::new();
        let since = last.unwrap_or(day - HISTORY.days());
        for entry in home.entries.iter().filter(|e| e.account == account) {
            if entry.posted <= since || entry.made > day {
                continue;
            }
            let Some(mut found) = entry_record("b", entry, day) else {
                continue;
            };
            let hold = record_id("b", entry, true);
            let was_pending = last.is_some_and(|last| entry.pending_amount(last).is_some());
            if !found.pending && was_pending && hold != found.provider_id {
                found.replaces_provider_id = Some(hold.clone());
                removed.push(hold);
            }
            found.amount_raw = written(-entry.pending_amount(day).unwrap_or(entry.amount));
            found.description = cleaned(&entry.text);
            records.push(found);
        }
        records.sort_by_key(|record| record.posted_on);
        let id = format!("second {}", account.name());
        let mut data = account_data(home, account, id, day, records);
        data.removed = removed;
        data
    };
    let mut answer = fetched(accounts.iter().map(|&account| of(account)).collect());
    answer.cursor = Some(day.to_string());
    answer
}

/// What the second provider makes of a bank's text: no prefix of the payment kind, and
/// capitals only where a word starts.
pub(super) fn cleaned(text: &str) -> String {
    let prefixes = ["POS DEBIT ", "ACH DEBIT ", "ACH CREDIT ", "SQ *", "TST* "];
    let bare = prefixes
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(text);
    let words = bare.split(' ').map(|word| {
        let mut letters = word.chars();
        letters.next().map_or_else(String::new, |first| {
            first.to_string() + &letters.as_str().to_lowercase()
        })
    });
    words.collect::<Vec<_>>().join(" ")
}

//! The bills of each planned item in short, for the pages: how they are paid, the one that comes
//! next and the last that was due. All of it is what [`Ledger::list_bills`] serves, read once for
//! every item, paused ones and those without a bill in these months included.

use std::collections::BTreeMap;

use coffer_domain::bills::{BillFact, BillState};
use coffer_domain::identity::Actor;
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::CalendarMonth;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::ways::Ways;
use super::{BillView, BilledItemView, Shown};
use crate::bills::stored::StoredBills;
use crate::ledger::bill_names::month_of;
use crate::ledger::{Ledger, LedgerError};

/// One item's bills in short.
pub(crate) struct BillsOfItem {
    pub(crate) item: BilledItemView,
    /// The first after today that nothing closed yet. Bills are known to the end of next month.
    pub(crate) next: Option<BillView>,
    /// The dates of `next` and of every later one that nothing closed yet: to the end of next month,
    /// the last day that a word may start on.
    pub(crate) to_come: Vec<Date>,
    /// The last of those after today and before `next`: each is paid or skipped ahead of its day.
    pub(crate) ahead: Option<BillView>,
    /// The last that was due today or earlier.
    pub(crate) latest: Option<BillView>,
    /// Whether it has bills this month and all of them are paid.
    pub(crate) is_month_paid: bool,
    /// Those due today or earlier that nothing closed, however long ago, soonest first. Of a date
    /// before anybody spoke, how it is paid is what holds today.
    pub(crate) open: Vec<BillView>,
}

/// The bills of every item with some, on a day of the household.
pub(crate) struct BillsByItem {
    pub(crate) today: Date,
    pub(crate) zone: TimeZone,
    items: BTreeMap<PlannedItemId, BillsOfItem>,
}

impl BillsByItem {
    /// Of these items, on `today` in UTC.
    #[cfg(test)]
    pub(crate) fn of_these(today: Date, of: impl IntoIterator<Item = BillsOfItem>) -> Self {
        Self {
            today,
            zone: TimeZone::UTC,
            items: of.into_iter().map(|of| (of.item.item, of)).collect(),
        }
    }

    /// Of the items that are wanted, as `stored` and `ways` have them on a day of a month in
    /// `zone`. An item that can't be read is left out.
    pub(in crate::ledger) fn read(
        (stored, ways): (&StoredBills, &Ways),
        when: (Date, CalendarMonth),
        zone: TimeZone,
        is_wanted: impl Fn(PlannedItemId) -> bool,
    ) -> Result<Self, LedgerError> {
        let shown = Shown::new(stored, ways);
        let items = shown.items.keys().copied();
        let items = items.filter(|item| is_wanted(*item));
        let items = items.map(|item| Ok((item, in_short(&shown, item, when)?)));
        Ok(Self {
            today: when.0,
            items: items.collect::<Result<_, LedgerError>>()?,
            zone,
        })
    }

    pub(crate) fn of(&self, item: PlannedItemId) -> Option<&BillsOfItem> {
        self.items.get(&item)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// An open `bill` with how it is paid: what holds `today`, each fact by itself, where nobody had
/// spoken by its date. What somebody said isn't known stays so.
fn as_known(ways: &Ways, bill: BillView, today: Date) -> BillView {
    let mut bill = ways.say(bill);
    let (autopay, paid_from) = ways.paid_on(bill.item, today);
    let is_said = |fact| {
        let mut words = ways.of(bill.item).iter();
        words.any(|one| one.way.fact() == fact && one.from <= Some(bill.due_on))
    };
    let (is_autopay_said, is_card_said) = (is_said(BillFact::Autopay), is_said(BillFact::PaidFrom));
    if !is_autopay_said {
        bill.autopay = autopay;
    }
    if !is_card_said {
        bill.paid_from = paid_from;
    }
    bill
}

fn in_short(
    shown: &Shown<'_>,
    item: PlannedItemId,
    (today, month): (Date, CalendarMonth),
) -> Result<BillsOfItem, LedgerError> {
    let bills = shown.stored.bills.of(item);
    let (past, later): (Vec<_>, Vec<_>) = bills.partition(|bill| bill.id.on <= today);
    let days = month.first_day()..month.next().first_day();
    let all = past.iter().chain(&later);
    let mut of_month = all.filter(|bill| days.contains(&bill.id.on)).peekable();
    let has_any = of_month.peek().is_some();
    let is_month_paid = has_any && of_month.all(|bill| bill.state == BillState::Paid);
    let to_come = later.iter().filter(|bill| bill.state == BillState::ToCome);
    let to_come: Vec<_> = to_come.collect();
    let closed = [BillState::Paid, BillState::Skipped];
    let ahead = later.iter().take_while(|bill| closed.contains(&bill.state));
    let open = past.iter().filter(|bill| bill.state == BillState::Open);
    let open = open.map(|bill| as_known(shown.ways, shown.bill(bill), today));
    let view = |bill| shown.ways.say(shown.bill(bill));
    Ok(BillsOfItem {
        item: shown.item(item)?,
        next: to_come.first().map(|bill| view(bill)),
        to_come: to_come.iter().map(|bill| bill.id.on).collect(),
        ahead: ahead.last().map(|bill| view(bill)),
        latest: past.last().map(|bill| view(bill)),
        is_month_paid,
        open: open.collect(),
    })
}

impl Ledger {
    /// The bills of `only` one item, or of each there is. An item that can't be read is left out.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access, as [`Self::list_bills`]; storage
    /// failures.
    pub(crate) async fn bills_by_item(
        &self,
        actor: &Actor,
        only: Option<PlannedItemId>,
    ) -> Result<BillsByItem, LedgerError> {
        self.authorize_forecast(actor).await?;
        let mut tx = self.store.begin_read().await?;
        let zone = self.time.applying(tx.household_zone().await?.as_ref());
        let today = self.time.today_in(&zone);
        let month = month_of(today)?;
        let ways = Ways::read(&mut tx).await?;
        let stored = StoredBills::read(&mut tx, today, month).await?;
        drop(tx);
        let is_wanted = |item| only.is_none_or(|only| only == item);
        BillsByItem::read((&stored, &ways), (today, month), zone, is_wanted)
    }
}

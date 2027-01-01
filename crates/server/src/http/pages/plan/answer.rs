//! "How it is paid" at the top of a bill's page (autopay design §7.5): the answer, what is due and
//! what waits, each with the button that cancels it (`cancel.rs`), and who said what in a fold.

use std::collections::BTreeMap;

use coffer_domain::ids::MemberId;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use maud::{Markup, html};

use super::Names;
use super::cancel;
use super::dues::Dues;
use super::how::{autopay_now, autopay_words, card_now, card_words, later, paid_from_words};
use super::list::{is_over, month_paid, paid_ahead};
use crate::http::pages::amounts::{day, magnitude};
use crate::ledger::LedgerError;
use crate::ledger::bill_names::BillSaidBy;
use crate::ledger::bills::{BillsByItem, BillsOfItem, HowPaid};
use crate::ledger::plan_items::PlannedItemView;

/// Who said a word, and when.
struct Sayers<'a> {
    members: &'a BTreeMap<MemberId, String>,
    zone: &'a TimeZone,
}

impl Sayers<'_> {
    fn words(&self, by: &BillSaidBy) -> String {
        let on = |at: Timestamp| day(self.zone.to_datetime(at).date());
        if by.agent.is_some() {
            return format!("An agent said it on {}.", on(by.at));
        }
        let name = self.members.get(&by.member);
        format!("{} said it.", name.map_or("A member", String::as_str))
    }

    /// One word of the fold.
    fn line(&self, title: &str, from: Option<Date>, by: &BillSaidBy) -> Markup {
        html! {
            li.item {
                div.item-main {
                    span.item-title { (title) }
                    span.item-meta {
                        @if let Some(from) = from { "From " (day(from)) ". " }
                        (self.words(by))
                    }
                }
            }
        }
    }

    /// Every word that holds or waits, in a fold.
    fn fold(&self, how: &HowPaid) -> Markup {
        let autopay = how.autopay.now.iter().chain(&how.autopay.waiting);
        let autopay: Vec<_> = autopay.collect();
        let paid_from = how.paid_from.now.iter().chain(&how.paid_from.waiting);
        let paid_from: Vec<_> = paid_from.collect();
        html! {
            @if !autopay.is_empty() || !paid_from.is_empty() {
                details.values {
                    summary { "Who said what" }
                    ul.items {
                        @for word in autopay {
                            (self.line(autopay_words(word.value), word.from, &word.said_by))
                        }
                        @for word in paid_from {
                            (self.line(&paid_from_words(word.value.as_ref()), word.from, &word.said_by))
                        }
                    }
                }
            }
        }
    }
}

/// The answer in a few words.
fn answer(how: &HowPaid) -> String {
    let card = card_now(how).map(card_words);
    match (autopay_now(how), card) {
        (Some(true), Some(card)) => format!("Autopay, from {card}"),
        (Some(true), None) => "Autopay".to_owned(),
        (Some(false), Some(card)) => format!("You pay it, from {card}"),
        (Some(false), None) => "You pay it".to_owned(),
        (None, Some(card)) => format!("Paid from {card}"),
        (None, None) => "Not known".to_owned(),
    }
}

/// What the answer leaves open: not known, whether nobody said or somebody said so.
fn left_open(how: &HowPaid) -> Option<&'static str> {
    match (autopay_now(how), card_now(how)) {
        (None, None) if how.autopay.now.is_none() && how.paid_from.now.is_none() => {
            Some("Nobody said whether it is on autopay, or what it is paid from.")
        }
        (None, None) => Some("Whether it is on autopay and what it is paid from are not known."),
        (None, Some(_)) => Some("Whether it is on autopay is not known."),
        (Some(_), None) => Some("What it is paid from is not known."),
        (Some(_), Some(_)) => None,
    }
}

/// The card with the answer, for whoever may read how bills are paid.
pub(super) struct AnswerCard<'a> {
    pub(super) item: &'a PlannedItemView,
    pub(super) of: &'a BillsOfItem,
    pub(super) read: &'a BillsByItem,
    pub(super) names: &'a Names<'a>,
    pub(super) members: &'a BTreeMap<MemberId, String>,
    /// The anti-forgery token of a viewer who may change the plan.
    pub(super) csrf: Option<&'a str>,
    /// Why a change wasn't cancelled, when one was asked to be.
    pub(super) not_cancelled: Option<&'static str>,
}

impl AnswerCard<'_> {
    pub(super) fn draw(&self) -> Result<Markup, LedgerError> {
        let of = self.of;
        let how = &of.item.how_paid;
        let dues = Dues::of(of, self.read.today);
        let ahead = paid_ahead(&self.item.schedule, of, self.read.today);
        let is_said = ahead.is_some() && is_over(self.item, of, self.read.today);
        let sayers = Sayers {
            members: self.members,
            zone: &self.read.zone,
        };
        Ok(html! {
            section.card id="how-paid" {
                h2.answer-label { "How it is paid" }
                @if let Some(why) = self.not_cancelled {
                    p.notice role="alert" { (why) }
                }
                p.answer-words { (answer(how)) }
                @if let Some(open) = left_open(how) { p { (open) } }
                @for line in dues.missing() { p { (line) } }
                @if let Some(early) = dues.early() { p { (early) } }
                @if let Some(ahead) = &ahead { p { (ahead) } }
                @if let Some(next) = &of.next {
                    p {
                        (dues.next(next.due_on, ahead.is_some())) " · " (magnitude(next.amount))
                    }
                }
                @for line in dues.out_of_sight() { p { (line) } }
                // One that is over said above when it was paid.
                @if let Some(paid) = month_paid(of, self.names).filter(|_| !is_said) { p { (paid) } }
                @if let Some(last) = &of.item.last_paid_from {
                    p { "The last " (last.bills) " were paid from " (last.account.name) "." }
                }
                @for (nth, later) in later(how).iter().enumerate() {
                    @let id = format!("waits-{nth}");
                    p id=(id) {
                        (later.since()) strong { (later.words) }
                        @if later.by_agent { " " span.chip.chip-quiet { "An agent said it" } }
                    }
                    @if let Some(csrf) = self.csrf {
                        (cancel::button(self.item.id, how, (later, &id), csrf)?)
                    }
                }
                (sayers.fold(how))
            }
        })
    }
}

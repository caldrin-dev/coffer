//! A purchase's orders (order links design §2 to §4): what each opens, who set the list, the
//! forms that change it and keep it, and the page that warns before an address coffer didn't
//! check. That page alone links to one, and coffer never redirects there.

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Redirect, Response};
use coffer_domain::ids::TransactionId;
use coffer_domain::orders::MAX_ORDERS;
use maud::{Markup, html};
use serde::Deserialize;

use super::{Names, detail, detail_path, refused, title, transaction_id};
use crate::http::AppState;
use crate::http::pages::account::viewer;
use crate::http::pages::amounts::{day, money};
use crate::http::pages::layout::{Frame, Nav, csrf_field, page as frame_page};
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::ledger::LedgerError;
use crate::ledger::transactions::{
    MAX_OTHERS, OrderLink, OrderView, OthersWithOrders, Revision, TransactionPatch, TransactionView,
};

/// Of every link that leaves coffer: the other site learns nothing of the page it was on.
const OUTSIDE: &str = "noopener noreferrer";
/// What a form says when the purchase isn't what its page showed.
const CHANGED: &str = "It changed since you opened it, so nothing was saved. Here is what it says \
    now: look at its orders and decide again.";
const EDIT_FINE: &str = "Write the shop's site and the order's number, such as \
    amazon.com:112-1234567-1234567, or an https address without a question mark. Empty a line to \
    remove its order. Agents can't change the list once you saved it, empty or not.";
const KEEP_FINE: &str = "Keeping the orders makes the list yours: agents can't change it any more.";

/// What the card says beyond the transaction itself.
pub(super) struct OrdersState {
    others: OthersWithOrders,
    /// Where the orders stayed when this one was just moved out of that one.
    stayed_on: Option<TransactionId>,
}

impl OrdersState {
    /// With `stayed_on` as the page's address has it, which anyone can write: it is believed only
    /// of a transaction of the same account that holds an order.
    pub(super) async fn read(
        state: &AppState,
        session: &PageSession,
        transaction: &TransactionView,
        stayed_on: Option<TransactionId>,
    ) -> Result<Self, PageError> {
        let actor = session.actor();
        let others = state.ledger.others_with_orders(&actor, transaction);
        let others = others.await.map_err(refused)?;
        let stayed_on = match stayed_on {
            None => None,
            Some(id) => match state.ledger.get_transaction(&actor, id).await {
                Ok(kept) => (kept.account == transaction.account && !kept.orders.is_empty())
                    .then_some(kept.id),
                Err(LedgerError::NotFound | LedgerError::Denied(_)) => None,
                Err(err) => return Err(refused(err)),
            },
        };
        Ok(Self { others, stayed_on })
    }
}

/// The orders, with the forms that change them for an actor who may.
pub(super) fn card(
    transaction: &TransactionView,
    state: &OrdersState,
    names: &Names,
    csrf: &str,
) -> Markup {
    let writes = names.may_write(transaction.account);
    let agents = transaction
        .orders_by
        .as_ref()
        .is_some_and(|by| by.agent.is_some());
    html! {
        section.card id="orders" {
            h2 { "Orders" }
            @if let Some(kept) = state.stayed_on {
                p.notice role="status" {
                    "The orders stayed on " a href=(detail_path(kept)) { "the one it was moved out of" }
                    ". Add here any that are this one's."
                }
            }
            @if !transaction.orders.is_empty() {
                ul.items {
                    @for (index, order) in transaction.orders.iter().enumerate() {
                        (order_item(transaction, index, order, &state.others))
                    }
                }
                @if state.others.more {
                    p.fine { "Only the latest " (MAX_OTHERS) " purchases with the same orders are named." }
                }
            }
            p { (set_by(transaction, names)) }
            @if writes {
                @if agents && !transaction.orders.is_empty() {
                    form method="post" action={ (orders_path(transaction.id)) "/keep" } {
                        (csrf_field(csrf))
                        (revision_field(transaction))
                        p.fine { (KEEP_FINE) }
                        button.btn type="submit" { "Keep these orders" }
                    }
                }
                (edit_form(transaction, csrf))
            }
        }
    }
}

fn orders_path(id: TransactionId) -> String {
    format!("{}/orders", detail_path(id))
}

/// The version of the transaction a form's page showed: the form changes that one or nothing.
fn revision_field(transaction: &TransactionView) -> Markup {
    html! { input type="hidden" name="revision" value=(transaction.revision.as_str()); }
}

fn set_by(transaction: &TransactionView, names: &Names) -> String {
    let Some(by) = &transaction.orders_by else {
        return "Nobody has given its orders yet.".to_owned();
    };
    let who = names.by(by);
    match (transaction.orders.is_empty(), by.agent) {
        (true, _) => format!("{who} said it has none. Agents can't change that."),
        (false, Some(_)) => format!("Set by {who}."),
        (false, None) => format!("Set by {who}. Agents can't change them."),
    }
}

/// An order with what opens it. One coffer didn't check leads to the page that warns.
fn order_item(
    transaction: &TransactionView,
    index: usize,
    order: &OrderView,
    others: &OthersWithOrders,
) -> Markup {
    let site = order.site.as_str();
    if let Some(mark) = order.mark {
        return html! {
            li.item {
                div.item-main {
                    p.item-title {
                        a href={ (orders_path(transaction.id)) "/" (mark) } {
                            "Order at " (site) ", not checked"
                        }
                    }
                }
            }
        };
    }
    let number = order.order.split_once(':').map_or("", |(_, number)| number);
    let id = format!("order-number-{index}");
    html! {
        li.item {
            div.item-main {
                p.item-title { (site) " " span id=(id) { (number) } }
                @for other in others.items.iter().filter(|other| other.orders.contains(&order.order)) {
                    @let other = &other.transaction;
                    p.item-meta {
                        "Also paid by " a href=(detail_path(other.id)) { (title(other)) } ", "
                        (money(other.amount)) ", " (day(other.posted_on))
                    }
                }
            }
            @match (order.link, &order.url) {
                (OrderLink::Order, Some(url)) => a.btn.btn-primary href=(url) rel=(OUTSIDE)
                    aria-label={ "Open order " (number) " at " (site) } { "Open order" },
                (OrderLink::History, Some(url)) => a.btn href=(url) rel=(OUTSIDE)
                    aria-label={ "Open purchase history at " (site) } { "Open purchase history" },
                _ => button.btn type="button" data-copy=(id) aria-describedby=(id)
                    { "Copy number" },
            }
        }
    }
}

/// The whole list, a line for each order and one more.
fn edit_form(transaction: &TransactionView, csrf: &str) -> Markup {
    let rows = (transaction.orders.len() + 1).min(MAX_ORDERS);
    html! {
        details.item-detail {
            summary { "Add, change or remove orders" }
            form method="post" action=(orders_path(transaction.id)) {
                (csrf_field(csrf))
                (revision_field(transaction))
                p.fine { (EDIT_FINE) }
                @for index in 0..rows {
                    label.field {
                        "Order " (index + 1)
                        input.input type="text" name={ "order_" (index) } autocomplete="off"
                            autocapitalize="none" spellcheck="false"
                            value=[transaction.orders.get(index).map(|order| order.order.as_str())];
                    }
                }
                button.btn.btn-primary type="submit" { "Save orders" }
            }
        }
    }
}

/// The unchecked address of `transaction` that `mark` names. The mark is all a request says of
/// it, so nothing but an address stored on this purchase can be shown.
fn unchecked<'a>(transaction: &'a TransactionView, mark: &str) -> Option<&'a OrderView> {
    let named = |one: &&OrderView| one.mark.is_some_and(|its| its.to_string() == mark);
    transaction.orders.iter().find(named)
}

/// Warns before an address coffer didn't check, every time.
pub(super) async fn warning(
    State(state): State<AppState>,
    session: PageSession,
    Path((id, mark)): Path<(String, String)>,
) -> Result<Response, PageError> {
    let actor = session.actor();
    let transaction = state
        .ledger
        .get_transaction(&actor, transaction_id(&id)?)
        .await
        .map_err(refused)?;
    let order = unchecked(&transaction, &mark).ok_or_else(PageError::not_found)?;
    let url = order.url.as_deref().ok_or_else(PageError::not_found)?;
    let names = Names::read(&state, &actor).await?;
    let viewer = viewer(&state, &session).await;
    let frame = Frame {
        look: session.look(&state).await,
        viewer: Some(&viewer),
        current: Some(Nav::Activity),
        narrow: false,
    };
    let heading = format!("This goes to {}.", order.site);
    let csrf = viewer.csrf.as_str();
    let content = html! {
        h1 { (heading) }
        section.card id="not-checked" {
            p {
                "coffer didn't check this address. Don't sign in or pay there unless you know it."
            }
            p { a.btn.btn-primary href=(url) rel=(OUTSIDE) { "Open " (order.site) } }
            @if names.may_write(transaction.account) {
                p.fine { (KEEP_FINE) " This warning stays." }
                div.item-actions {
                    form method="post" action={ (orders_path(transaction.id)) "/keep" } {
                        (csrf_field(csrf))
                        (revision_field(&transaction))
                        button.btn type="submit" { "Keep" }
                    }
                    form method="post" action={ (orders_path(transaction.id)) "/" (mark) "/remove" } {
                        (csrf_field(csrf))
                        (revision_field(&transaction))
                        button.btn type="submit" { "Remove" }
                    }
                }
            }
        }
        p { a href=(detail_path(transaction.id)) { "Back to " (title(&transaction)) } }
    };
    Ok(frame_page(&frame, &heading, &content).into_response())
}

/// An order to send, with the line of the form it is on.
type Row = (usize, String);

/// Sends the list `rows` makes of the transaction as it is now, at the revision the form's page
/// showed. When it isn't that any more, or `rows` finds nothing to act on, nothing is saved and
/// the page is shown as it is now.
async fn change(
    state: &AppState,
    session: &PageSession,
    id: &str,
    (csrf, revision): (&str, Option<Revision>),
    rows: impl FnOnce(&TransactionView) -> Option<Vec<Row>>,
) -> Result<Response, PageError> {
    let actor = session.verify(state, csrf)?;
    let id = transaction_id(id)?;
    let current = state.ledger.get_transaction(&actor, id).await;
    let rows = rows(&current.map_err(refused)?);
    let (Some(revision), Some(rows)) = (revision, rows) else {
        return detail::render(state, session, id, Some(CHANGED)).await;
    };
    let orders = rows.iter().map(|(_, text)| text.clone().into()).collect();
    let patch = TransactionPatch {
        expected_revision: Some(revision),
        orders: Some(orders),
        ..TransactionPatch::default()
    };
    match state.ledger.update_transaction(&actor, id, patch).await {
        Ok(_) => Ok(Redirect::to(&detail_path(id)).into_response()),
        Err(LedgerError::ChangedSince(_)) => {
            detail::render(state, session, id, Some(CHANGED)).await
        }
        Err(LedgerError::Order { index, why }) => {
            let line = rows.get(index).map_or(index, |(line, _)| *line) + 1;
            // The API marks what is typed with backticks, which a page would show as they are.
            let why = why.to_string().replace('`', "\"");
            Err(PageError::invalid(&format!(
                "Order {line}: {why}. Nothing was saved."
            )))
        }
        Err(err) => Err(refused(err)),
    }
}

/// The list form: its token, the version it showed, and `order_<line>` for each line.
#[derive(Deserialize)]
pub(super) struct EditForm {
    #[serde(default)]
    csrf: String,
    revision: Option<Revision>,
    #[serde(flatten)]
    lines: BTreeMap<String, String>,
}

/// The lines that aren't empty, in the form's order. A field the form doesn't have is refused
/// with the whole form.
fn lines(sent: &BTreeMap<String, String>) -> Result<Vec<Row>, PageError> {
    let mut rows = Vec::new();
    for (name, text) in sent {
        let line = (0..MAX_ORDERS).find(|line| *name == format!("order_{line}"));
        let line = line.ok_or_else(|| PageError::invalid("the form could not be read"))?;
        let text = text.trim();
        if !text.is_empty() {
            rows.push((line, text.to_owned()));
        }
    }
    rows.sort_unstable_by_key(|(line, _)| *line);
    Ok(rows)
}

/// Replaces the list with the form's.
pub(super) async fn edit(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<EditForm>,
) -> Result<Response, PageError> {
    let shown = (form.csrf.as_str(), form.revision);
    session.verify(&state, shown.0)?;
    let rows = lines(&form.lines)?;
    change(&state, &session, &id, shown, |_| Some(rows)).await
}

/// Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShownForm {
    #[serde(default)]
    csrf: String,
    revision: Option<Revision>,
}

/// The orders of `transaction` but the one `without` names.
fn listed(transaction: &TransactionView, without: Option<&OrderView>) -> Vec<Row> {
    let orders = transaction.orders.iter().enumerate();
    let left = orders.filter(|(_, order)| Some(*order) != without);
    left.map(|(line, order)| (line, order.order.clone()))
        .collect()
}

/// Sends the list as it is, which makes it the person's.
pub(super) async fn keep(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<ShownForm>,
) -> Result<Response, PageError> {
    let shown = (form.csrf.as_str(), form.revision);
    let rows = |now: &TransactionView| Some(listed(now, None));
    change(&state, &session, &id, shown, rows).await
}

/// Takes the unchecked address `mark` names out of the list.
pub(super) async fn remove(
    State(state): State<AppState>,
    session: PageSession,
    Path((id, mark)): Path<(String, String)>,
    PageForm(form): PageForm<ShownForm>,
) -> Result<Response, PageError> {
    let shown = (form.csrf.as_str(), form.revision);
    let rows = |now: &TransactionView| Some(listed(now, Some(unchecked(now, &mark)?)));
    change(&state, &session, &id, shown, rows).await
}

#[cfg(test)]
mod tests {
    use coffer_domain::ids::AccountId;
    use coffer_domain::orders::EntryMark;

    use super::{OrdersState, card};
    use crate::http::pages::transactions::fixtures::{by_member, names, transaction};
    use crate::ledger::transactions::{OrderLink, OrderView, OthersWithOrders};

    /// Who only reads the account sees the orders and what they open, without a form.
    #[test]
    fn a_reader_gets_the_links_and_no_form() {
        let account = AccountId::new();
        let mut purchase = transaction(account, -1_999);
        purchase.orders = vec![OrderView {
            order: "https://shop.example/1".to_owned(),
            site: "shop.example".to_owned(),
            link: OrderLink::NotChecked,
            url: Some("https://shop.example/1".to_owned()),
            mark: Some(EntryMark([0x3f, 0x9a, 0x1c, 0x2e, 0x7b, 0x04])),
        }];
        purchase.orders_by = Some(by_member());
        let state = OrdersState {
            others: OthersWithOrders::default(),
            stayed_on: None,
        };
        for (writable, forms) in [(&[][..], 0), (&[account][..], 1)] {
            let names = names(&[account], writable);
            let drawn = card(&purchase, &state, &names, "token").into_string();
            assert!(drawn.contains("/orders/3f9a1c2e7b04\">Order at shop.example, not checked"));
            assert_eq!(drawn.matches("<form").count(), forms);
        }
    }
}

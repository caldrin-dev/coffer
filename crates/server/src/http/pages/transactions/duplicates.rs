//! Possible duplicates (spec §6.2, §8.4): the transactions one may duplicate, each with the
//! forms that merge the two either way or say it isn't a duplicate, and the records a merged
//! one holds, each with the form that moves it back into a transaction of its own. They do what
//! `mergeTransactions`, `dismissDuplicate` and `unmergeTransaction` do.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Redirect;
use coffer_domain::ids::TransactionId;
use coffer_domain::transactions::TransactionFlag;
use maud::{Markup, html};
use serde::Deserialize;

use super::{Names, detail_path, refused, title, transaction_id};
use crate::http::AppState;
use crate::http::pages::amounts::{day, money};
use crate::http::pages::layout::csrf_field;
use crate::http::pages::{PageError, PageForm, PageSession};
use crate::http::problem::{Problem, ProblemCode};
use crate::ledger::LedgerError;
use crate::ledger::duplicates::{MERGE_CUTS_SAID, MERGE_DROPS_ENTRY, MERGE_INTO_ENTERED};
use crate::ledger::transactions::{Revision, TransactionView};

const MERGE_FINE: &str = "Merging moves the other's bank records into the one kept and deletes the \
    other. The one kept keeps its own category, parts, review, notes, assignee and payee, so keep \
    the one that holds them. If only one of the two was entered by hand, it is the one kept \
    whichever you choose, and shows what the bank says from then on. What somebody said of the bills \
    the other paid goes to the one kept, unless that one says otherwise or pays less.";
const DISCARD: &str = "If the one deleted holds any of those, a transfer link, or something said of \
    its bills that the one kept can't hold, discard them.";
const BOTH_ENTERED: &str = "Both were entered by hand, so merging deletes one of the two that were \
    typed. To merge, tick the box to discard it.";
/// The service's conflict when the box wasn't ticked, in the page's words: it names the API's
/// field, which the page doesn't show.
const MERGE_HOLDS: &str = "The one to delete holds a category, parts, a review, notes, an \
    assignee, a payee of its own, a transfer link, or other orders than a person gave the one to \
    keep. To merge anyway, tick the box to discard them.";
/// The same when somebody said which bill it paid, or whose it isn't.
const MERGE_CUTS: &str = "Somebody said which bill the one to delete paid, or that it isn't a bill's, \
    and the one to keep says otherwise or pays less than that. To merge anyway, tick the box to \
    discard what the one kept can't hold.";
/// The same when it was asked the wrong way round: ticking the box there wouldn't do.
const MERGE_HOLDS_TURNED: &str = "Only one of the two was entered by hand, so it is the one kept, and the other \
    holds a category, parts, a review, notes, an assignee, a payee of its own or a transfer link. \
    To merge anyway, keep the one entered by hand and tick the box to discard what the other holds.";
/// The same when the one to delete holds nothing but that a person typed it.
const MERGE_DROPS: &str = "The one to delete was entered by hand too, so what was typed would be \
    lost. To merge anyway, tick the box to discard it.";
const CANDIDATES_GONE: &str = "The ones it may duplicate are gone.";
const UNMERGE_FINE: &str = "Moving a record out makes it a transaction of its own, with nothing \
    filed or reviewed. Orders that came with the record go along. They stay if a person changed \
    the list since, as do those an agent gave that name no bank record. This one keeps the rest of \
    what it holds. Later syncs keep them apart. Coffer then asks again whether either is another \
    purchase it resembles.";

/// The transactions `transaction` may duplicate, as the actor sees them. One gone since, merged
/// or deleted, is left out.
pub(super) async fn candidates(
    state: &AppState,
    session: &PageSession,
    transaction: &TransactionView,
) -> Result<Vec<TransactionView>, PageError> {
    if !transaction
        .flags
        .contains(&TransactionFlag::PossibleDuplicate)
    {
        return Ok(Vec::new());
    }
    let actor = session.actor();
    let mut found = Vec::new();
    for id in &transaction.duplicate_candidates {
        match state.ledger.get_transaction(&actor, *id).await {
            Ok(candidate) => found.push(candidate),
            Err(LedgerError::NotFound) => {}
            Err(err) => return Err(refused(err)),
        }
    }
    Ok(found)
}

/// The possible duplicates and the merged records, each with the forms the actor may use;
/// nothing when there are neither.
pub(super) fn card(
    transaction: &TransactionView,
    candidates: &[TransactionView],
    names: &Names,
    csrf: &str,
) -> Markup {
    let flagged = transaction
        .flags
        .contains(&TransactionFlag::PossibleDuplicate);
    // One entered by hand can lose its last record: it goes back to what the person entered.
    let merged = transaction.sources.len() > usize::from(!transaction.entered_by_hand);
    if !flagged && !merged {
        return html! {};
    }
    let writes = names.may_write(transaction.account);
    html! {
        section.card id="duplicates" {
            h2 { "Duplicates" }
            @if flagged {
                @if candidates.is_empty() {
                    p { (CANDIDATES_GONE) }
                } @else {
                    p { "This may be the same purchase as:" }
                    @for candidate in candidates {
                        (candidate_item(transaction, candidate, names, csrf))
                    }
                }
                @if writes {
                    form method="post" action={ (detail_path(transaction.id)) "/dismiss-duplicate" } {
                        (csrf_field(csrf))
                        input type="hidden" name="candidates" value=(shown(candidates));
                        p.fine {
                            "Saying it isn't a duplicate clears the mark, here and on their side, and "
                            "is remembered: you aren't asked about these again unless a bank takes "
                            "back a record of one. You may be asked about another one next."
                        }
                        button.btn type="submit" { "It isn't a duplicate" }
                    }
                }
            }
            @if merged {
                h3 { "Bank records merged into it" }
                @if writes {
                    p.fine { (UNMERGE_FINE) }
                }
                table.sums {
                    tbody {
                        @for source in &transaction.sources {
                            tr {
                                th scope="row" {
                                    (day(source.posted_on))
                                    @if source.pending { ", pending" }
                                }
                                td { (source.amount_raw) " as the bank wrote it" }
                                @if writes {
                                    td {
                                        form method="post" action={ (detail_path(transaction.id)) "/unmerge" } {
                                            (csrf_field(csrf))
                                            input type="hidden" name="source" value=(source.id);
                                            button.btn type="submit" { "Move it out" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The ids of the candidates the page shows, comma-separated: "It isn't a duplicate" is about
/// these, whatever is asked by the time it is pressed.
fn shown(candidates: &[TransactionView]) -> String {
    let ids: Vec<String> = candidates.iter().map(|one| one.id.to_string()).collect();
    ids.join(",")
}

/// A possible duplicate, with the forms that merge the two either way for an actor who can change
/// both accounts.
fn candidate_item(
    transaction: &TransactionView,
    candidate: &TransactionView,
    names: &Names,
    csrf: &str,
) -> Markup {
    html! {
        div.item {
            div.item-main {
                p.item-title { a href=(detail_path(candidate.id)) { (title(candidate)) } }
                p.item-meta {
                    (money(candidate.amount)) ", " (day(candidate.posted_on)) ", "
                    (names.account(candidate.account))
                    @if candidate.pending { ", pending" }
                }
            }
            @if names.may_write(transaction.account) && names.may_write(candidate.account) {
                details.item-detail {
                    summary { "Merge" }
                    p.fine { (MERGE_FINE) }
                    @if transaction.orders_by.is_some() || candidate.orders_by.is_some() {
                        p.fine { "Orders of this one: " (orders_of(transaction)) }
                        p.fine { "Orders of that one: " (orders_of(candidate)) }
                    }
                    (merge_form(transaction, candidate, "Keep this one, delete that one", csrf))
                    (merge_form(candidate, transaction, "Keep that one, delete this one", csrf))
                }
            }
        }
    }
}

/// The orders of `one` and who gave them, which a merge may discard. An address stands as text,
/// since coffer didn't check where it leads.
fn orders_of(one: &TransactionView) -> String {
    let Some(by) = &one.orders_by else {
        return "none given".to_owned();
    };
    let whose = by.agent.map_or("a person", |_| "an agent");
    if one.orders.is_empty() {
        return format!("{whose} said it has none");
    }
    let orders: Vec<&str> = one.orders.iter().map(|one| one.order.as_str()).collect();
    format!("{}, given by {whose}", orders.join(", "))
}

/// The form that merges `duplicate` into `target`, as the page shows the two.
fn merge_form(
    target: &TransactionView,
    duplicate: &TransactionView,
    label: &str,
    csrf: &str,
) -> Markup {
    html! {
        form method="post" action={ (detail_path(target.id)) "/merge" } {
            (csrf_field(csrf))
            input type="hidden" name="duplicate" value=(duplicate.id);
            input type="hidden" name="expected_revision" value=(target.revision.as_str());
            input type="hidden" name="expected_duplicate_revision" value=(duplicate.revision.as_str());
            @if target.entered_by_hand && duplicate.entered_by_hand {
                p.fine { (BOTH_ENTERED) }
            }
            label.choice {
                input type="checkbox" name="discard" value="yes";
                (DISCARD) " " (DISCARD_ORDERS)
            }
            button.btn type="submit" { (label) }
        }
    }
}

const DISCARD_ORDERS: &str = "That includes the orders a person gave it, or their word that it \
    has none, when a person gave the one kept others.";
/// Ticking the box agrees to lose what the page showed, not what someone changed since.
const MERGE_STALE: &str = "One of the two changed since this page was opened, so nothing was \
    merged. Open it again, look at both and decide again.";

/// The box ticked on a page opened before coffer sent the versions along.
const MERGE_UNREAD: &str = "This form doesn't say what it showed of the two, so nothing was \
    merged. Open the page again, look at both and decide again.";

/// Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MergeForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    duplicate: String,
    #[serde(default)]
    discard: String,
    /// The versions of the two that the page showed.
    expected_revision: Option<Revision>,
    expected_duplicate_revision: Option<Revision>,
}

/// Merges the form's duplicate into the transaction of the path, then shows the one kept.
pub(super) async fn merge(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<MergeForm>,
) -> Result<Redirect, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let target = transaction_id(&id)?;
    let duplicate: TransactionId = form
        .duplicate
        .parse()
        .map_err(|_| PageError::invalid("the form could not be read"))?;
    let discard = match form.discard.as_str() {
        "" => false,
        "yes" => true,
        _ => return Err(PageError::invalid("not an answer the form offers")),
    };
    // Without the box nothing of anyone's is lost, so a change since doesn't matter.
    let expected = if discard {
        if form.expected_revision.is_none() || form.expected_duplicate_revision.is_none() {
            return Err(PageError(
                Problem::new(StatusCode::CONFLICT, ProblemCode::Conflict, "Conflict")
                    .with_detail(MERGE_UNREAD.to_owned()),
            ));
        }
        crate::ledger::duplicates::MergedRevisions {
            target: form.expected_revision,
            duplicate: form.expected_duplicate_revision,
        }
    } else {
        crate::ledger::duplicates::MergedRevisions::default()
    };
    let ledger = &state.ledger;
    let merged = ledger.merge_as_read(&actor, target, duplicate, discard, &expected);
    match merged.await {
        // One entered by hand is kept, whichever way it was asked.
        Ok(kept) => Ok(Redirect::to(&detail_path(kept.id))),
        Err(LedgerError::ChangedSince(_)) => Err(PageError(
            Problem::new(StatusCode::CONFLICT, ProblemCode::Conflict, "Conflict")
                .with_detail(MERGE_STALE.to_owned()),
        )),
        Err(LedgerError::Conflict(ProblemCode::MergeConflict, MERGE_INTO_ENTERED)) => {
            Err(PageError(
                Problem::new(StatusCode::CONFLICT, ProblemCode::MergeConflict, "Conflict")
                    .with_detail(MERGE_HOLDS_TURNED.to_owned()),
            ))
        }
        Err(LedgerError::Conflict(ProblemCode::MergeConflict, MERGE_DROPS_ENTRY)) => {
            Err(PageError(
                Problem::new(StatusCode::CONFLICT, ProblemCode::MergeConflict, "Conflict")
                    .with_detail(MERGE_DROPS.to_owned()),
            ))
        }
        Err(LedgerError::Conflict(ProblemCode::MergeConflict, MERGE_CUTS_SAID)) => Err(PageError(
            Problem::new(StatusCode::CONFLICT, ProblemCode::MergeConflict, "Conflict")
                .with_detail(MERGE_CUTS.to_owned()),
        )),
        Err(LedgerError::Conflict(ProblemCode::MergeConflict, _)) if !discard => Err(PageError(
            Problem::new(StatusCode::CONFLICT, ProblemCode::MergeConflict, "Conflict")
                .with_detail(MERGE_HOLDS.to_owned()),
        )),
        Err(err) => Err(refused(err)),
    }
}

/// Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UnmergeForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    source: String,
}

/// Moves the form's record into a transaction of its own, then shows that one.
pub(super) async fn unmerge(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<UnmergeForm>,
) -> Result<Redirect, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let id = transaction_id(&id)?;
    let source = form
        .source
        .parse()
        .map_err(|_| PageError::invalid("the form could not be read"))?;
    let done = state
        .ledger
        .unmerge_with_orders(&actor, id, source, None)
        .await
        .map_err(refused)?;
    let page = detail_path(done.created.id);
    Ok(Redirect::to(&match done.orders_stayed_on {
        Some(kept) => format!("{page}?orders_stayed_on={kept}"),
        None => page,
    }))
}

/// Unknown fields are refused: a forged form fails whole.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DismissForm {
    #[serde(default)]
    csrf: String,
    /// Those the page showed, comma-separated; empty when they were gone.
    #[serde(default)]
    candidates: String,
}

/// Says the transaction isn't a duplicate of the candidates the page showed, as
/// `dismissDuplicate` does.
pub(super) async fn dismiss(
    State(state): State<AppState>,
    session: PageSession,
    Path(id): Path<String>,
    PageForm(form): PageForm<DismissForm>,
) -> Result<Redirect, PageError> {
    let actor = session.verify(&state, &form.csrf)?;
    let id = transaction_id(&id)?;
    let named = form.candidates.split(',').filter(|one| !one.is_empty());
    let named = named
        .map(str::parse)
        .collect::<Result<Vec<TransactionId>, _>>()
        .map_err(|_| PageError::invalid("the form could not be read"))?;
    state
        .ledger
        .dismiss_duplicate(&actor, id, &named)
        .await
        .map_err(refused)?;
    Ok(Redirect::to(&detail_path(id)))
}

#[cfg(test)]
mod tests;

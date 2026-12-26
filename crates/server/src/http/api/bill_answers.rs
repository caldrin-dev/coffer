//! `/api/v1/plan-items/{item_id}/bills`: saying what became of one item's bills.

use axum::Json;
use axum::extract::State;
use coffer_domain::ids::PlannedItemId;
use jiff::civil::Date;
use serde::Deserialize;
use utoipa::IntoParams;

use super::extract::{TypedJson, TypedPath};
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem, ProblemBody};
use crate::ledger::bill_answers::BillAnswersInput;
use crate::ledger::bills::ItemBillsView;

/// Path of one item's bills.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
pub struct ItemBillsPath {
    /// The planned item's id.
    pub item_id: PlannedItemId,
}

/// Path of one bill.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
pub struct BillPath {
    /// The planned item's id.
    pub item_id: PlannedItemId,
    /// The date of the bill (ISO 8601).
    pub due_on: Date,
}

/// Says what became of a planned item's bills.
#[utoipa::path(
    put,
    path = "/api/v1/plan-items/{item_id}/bills",
    operation_id = "answerBills",
    tag = tags::PLAN,
    description = "Says what became of one item's bills, all that is sent or none of it: 1 to 500 \
                   things. coffer then matches the payments again. The answer is the item with its \
                   new `revision`, its bills of the dates you named and every other bill, of \
                   another item too, whose state, payments, amount or `held` this changed, each \
                   as `listBills` shows it, but none that `ended_on` took away. So look at `item` of each: a payment that coffer took for another \
                   item's bill leaves that one owed.\n\n\
                   `still_owed` is a 409 `conflict` when the payment that closed the bill pays the \
                   item's bills of other dates too: `detail` names those dates and what to do. \
                   Another answer in its place takes back what it said of payments.\n\n\
                   *What can be said.* `paid_by`: this payment paid that bill, whole or in part. \
                   A bill that is paid stays paid while its payments come to all of it, this one \
                   included: coffer's own links then count for what is still needed. Else it takes \
                   the place of coffer's own links of the payment, and always of a refusal of it and \
                   of `skipped` or `paid_another_way`. `not_paid_by`: this payment isn't the \
                   item's, so its links with the item go and it is never offered for it again; \
                   `may_pay_again` takes that back. `answers`, one for each date: `paid_in_full` \
                   closes a bill paid in part (beside payments in `paid_by` that, with what people \
                   and agents linked before, pay the bill whole, it is true already: a member's is \
                   kept, so that no agent can open the bill again, and an agent's is taken as true \
                   and not kept); `paid_another_way` and `skipped` close one that payments didn't, \
 and `still_owed` holds one until it is paid and, if payments \
                   closed it, says that they aren't the item's. `still_owed` also takes back the \
                   settlement of the bill's month. What isn't sent stays as it is, and what is \
                   said already writes nothing. If a bill you answer wouldn't be as you say with \
                   all that the request says, it is a 409 `conflict` that says why, and nothing is \
                   written.\n\n\
                   *Who says it.* A member's word stands above an agent's. An agent can't change \
                   or take back a link, an answer or a refusal that a member gave themselves: 409 \
                   `answered_by_member`. What an agent closes beyond what was paid counts at once \
                   and is in `closed_by_agents` of `listBills` for 30 days.\n\n\
                   *The revision.* An agent sends the item's `revision` from `listBills`, and a \
                   person may. If anything shown of the item changed since, it is a 409 `conflict` \
                   and nothing is written. So a retry whose first answer was lost is one too: read \
                   the bills again.\n\n\
                   `paid_another_way` is a 409 `conflict` while payments may be the bill's own. \
                   `detail` names up to 5: say of each what it is, in the same request if you \
                   like.\n\n\
                   *Once for the whole item.* `ended_on`: it has no bill from that day on. It is a \
                   409 `conflict` that names the bills if one since was paid, even in part, and one \
                   that names the months if it would change the bills of a settled month, a past \
                   one too. It is one as well unless the day is after the first date of the item's \
                   latest schedule: say then of each bill what became of it. `paid_outside_from`: \
                   it is paid from that day on where coffer can't see. `null` takes either back, \
                   but an end only while nobody changed the schedule since and no settled month \
                   would get bills back.\n\n\
                   `becomes_planned` of a payment makes what it paid of its bill the planned \
                   amount, from the bill's month or this one, whichever is later. For a bill after \
                   next month it is a 422, unless that amount is planned already. A one-off has one \
                   bill, so its amount may change however far ahead it is due, and is a 422 once its \
                   month is over. An agent gets a 409 `conflict` when the new amount would close a \
                   bill that was paid only in part, this one or another of the item: `detail` names \
                   the bill, and `paid_in_full` of it in the same request says that the part was \
                   all of it. A bill of a past month stays as it is, so a part of it may be the new \
                   amount.\n\n\
                   An agent can't change what a member said of the item, \
                   nor its schedule while a member's end stands, nor say `paid_outside_from` over \
                   an open bill that a member answered for or linked a payment to. An end and \
                   `paid_outside_from` that an agent said are in `items_by_agents` of `listBills` \
                   for 30 days; a new amount is in the audit log only.\n\n\
                   *How it is paid.* `how_paid` says whether the item is on `autopay` and what it \
                   is `paid_from`: an open `account`, or `other`, a short text for a card that \
                   isn't in coffer. An `other` that is the name of an open account, but for case \
                   and the spaces around it, is a 422: send `account` with its id, or add the last \
                   digits of a card that only shares the name. Each fact sent is one thing said, `null` that it isn't known, \
                   and one left out stays. It holds from the day `from` until the day of the next \
                   word: a day from the first of last month to the last of next month, or left out \
                   the first of this month. A one-off has one bill and takes no `from`. The item \
                   must be a bill in that month: a budget or income is a 422. A member's word takes \
                   away what agents said for later, and an agent gets a 409 `answered_by_member` \
                   where a member's word holds, a `null` too. An agent may say `paid_from` when \
                   the member told it or `last_paid_from` shows it, and `autopay` only when the \
                   member told it. It closes, holds and matches nothing. What an agent said is in \
                   `items_by_agents` for 30 days. One that would leave an item with more than 200 \
                   words gets a 409 `conflict`.\n\n\
                   `getForecast` counts `ended_on` and `becomes_planned` at once, since they change \
                   the plan. It doesn't read the rest yet: it goes by the payments it finds and by \
                   the months settled.\n\n\
                   Needs `write`; a token limited to areas needs `plan`, and one with account \
                   grants also `all` at `write`, decided before anything is looked up. An unknown \
                   item is a 404, and so is a goal, which has no bills.",
    security(("bearer" = [])),
    params(ItemBillsPath),
    request_body = BillAnswersInput,
    responses(
        (status = 200, description = "The item and its bills as they are now.", body = ItemBillsView),
        (status = 409, description = "`conflict`: the bills aren't as `revision` says any more, or \
                                      what is said doesn't fit what was paid. \
                                      `answered_by_member`: an agent would change what a member \
                                      said. Nothing was written.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn answer(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<ItemBillsPath>,
    TypedJson(asked): TypedJson<BillAnswersInput>,
) -> Result<Json<ItemBillsView>, Problem> {
    let saved = state.ledger.answer_bills(&actor, path.item_id, &asked);
    Ok(Json(saved.await?))
}

/// Takes back what was said of one bill.
#[utoipa::path(
    delete,
    path = "/api/v1/plan-items/{item_id}/bills/{due_on}",
    operation_id = "undoBillAnswer",
    tag = tags::PLAN,
    description = "Takes back all that was said of the bill of one date: its answer, the payments \
                   somebody linked to it, and what `still_owed` said of payments. coffer then \
                   matches the payments again, and the answer is as that of `answerBills`: the item, \
                   this bill if there is one, and every bill it changed. A payment refused by \
                   itself stays refused: `may_pay_again` of `answerBills` takes that back.\n\n\
                   With nothing said it writes nothing and answers the same. The item needn't have \
                   a bill on that date any more. A settlement of the month stays, and only what it \
                   said of this bill goes.\n\n\
                   An agent takes back what agents said and leaves what a member said themselves. \
                   When there is nothing else, it is a 409 `answered_by_member`. When it takes back \
                   `paid_in_full` and the planned amount is by now no more than what was paid, the \
                   bill would stay closed and be on no list: a 409 `conflict` for an agent, and a \
                   member may.\n\n\
                   Needs `write`; a token limited to areas needs `plan`, and one with account \
                   grants also `all` at `write`, decided before anything is looked up. An unknown \
                   item is a 404, and so is a goal.",
    security(("bearer" = [])),
    params(BillPath),
    responses(
        (status = 200, description = "The item and its bills as they are now.", body = ItemBillsView),
        (status = 409, description = "`answered_by_member`: only a member said something of this \
                                      bill, and an agent asks. `conflict`: something stored of the \
                                      item can't be read, or an agent's undoing would leave a bill \
                                      closed by a lower amount alone. Nothing was written.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn undo(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<BillPath>,
) -> Result<Json<ItemBillsView>, Problem> {
    let undone = state
        .ledger
        .undo_bill_answer(&actor, path.item_id, path.due_on);
    Ok(Json(undone.await?))
}

//! What agents changed, the reports they leave and the questions they ask.

use super::Row;

pub(super) const WORDS: &[Row] = &[
    (
        "get_agent_activity.from",
        "The first day, written exactly `YYYY-MM-DD`.",
        "",
    ),
    (
        "get_agent_activity.to",
        "The last day, included, written exactly `YYYY-MM-DD`: at most 92 days with `from`.",
        "At most 92 days with `from`.",
    ),
    (
        "list_agent_reports.after list_agent_questions.after",
        "The `next` cursor of the previous page.",
        "",
    ),
    (
        "list_agent_reports.limit",
        "The most reports to return, clamped to 1 to 200: 50 by default.",
        "Clamped to 1 to 200: 50 by default.",
    ),
    (
        "list_agent_questions.limit",
        "The most questions to return, clamped to 1 to 200: 50 by default.",
        "Clamped to 1 to 200: 50 by default.",
    ),
    (
        "list_agent_questions.state",
        "Only the questions in this state on the household's today. What became of a question. \
         Nothing stores it: one that nobody answered expires when its last day is over in the \
         household, or once its agent's token is revoked.",
        "One that nobody answered is `expired` once its last day is over.",
    ),
    ("create_agent_report", "A report to leave.", ""),
    (
        "create_agent_report.from",
        "The first day it is about, written exactly `YYYY-MM-DD`, in the years 1970 to 2200.",
        "The first day it is about, in the years 1970 to 2200.",
    ),
    (
        "create_agent_report.to",
        "The last day it is about, included, written exactly `YYYY-MM-DD`: not before `from`, at \
         most 92 days with it, and not after the household's today.",
        "The last day it is about, included: not before `from`, at most 92 days with it, and not \
         after the household's today.",
    ),
    (
        "create_agent_report.text",
        "Plain text of 1 to 600 characters on one line, at least one of them visible.",
        "One line of plain text.",
    ),
    (
        "create_agent_report.findings",
        "Up to 5 findings that each stand alone, plain text of 1 to 200 characters on one line, \
         at least one of them visible. By default none.",
        "Each stands alone, one line of plain text. By default none.",
    ),
    ("create_agent_question", "A question to ask.", ""),
    (
        "create_agent_question.question",
        "Plain text of 1 to 300 characters on one line, at least one of them visible.",
        "One line of plain text.",
    ),
    (
        "create_agent_question.answers",
        "2 to 4 answers to choose from, plain text of 1 to 60 characters on one line, at least \
         one of them visible. They must differ in more than capitals and spaces.",
        "One line of plain text each. They must differ in more than capitals and spaces.",
    ),
    (
        "create_agent_question.if_unanswered",
        "What you will do, or leave, if nobody answers by the end of `last_day`. Plain text of 1 \
         to 200 characters on one line, at least one of them visible.",
        "What you will do, or leave, if nobody answers by the end of `last_day`. One line of \
         plain text.",
    ),
    (
        "create_agent_question.last_day",
        "The last day to answer it, written exactly `YYYY-MM-DD`: from the household's today to \
         31 days after it.",
        "From the household's today to 31 days after it.",
    ),
    (
        "create_agent_question.about|0",
        "The one thing it is about, which must exist. `null`, or left out, for none. The one \
         thing a question is about.",
        "The one thing it is about, which must exist.",
    ),
    (
        "create_agent_question.about|0|0",
        "A transaction, by its id.",
        "",
    ),
    (
        "create_agent_question.about|0|0.id",
        "A transaction, by its id. UUIDv7",
        "",
    ),
    (
        "create_agent_question.about|0|1",
        "A planned item, by its id.",
        "",
    ),
    (
        "create_agent_question.about|0|1.id",
        "A planned item, by its id. UUIDv7",
        "",
    ),
];

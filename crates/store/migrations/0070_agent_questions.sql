-- The questions agents ask the household, and the one answer each may have
-- (docs/superpowers/specs/2026-12-24-coffer-app-api-design.md §7.5).

-- One question. Whether it is open or expired isn't here: that follows from the household's day.
CREATE TABLE agent_questions (
    id             TEXT PRIMARY KEY CHECK (length(id) = 36),
    agent_id       TEXT NOT NULL REFERENCES agent_tokens (id),
    -- The agent's words, plain text and never anything else.
    question       TEXT NOT NULL CHECK (length(question) BETWEEN 1 AND 300),
    answers_json   TEXT NOT NULL
        CHECK (json_valid(answers_json) AND json_type(answers_json) = 'array'
               AND json_array_length(answers_json) BETWEEN 2 AND 4),
    if_unanswered  TEXT NOT NULL CHECK (length(if_unanswered) BETWEEN 1 AND 200),
    -- The household's last day to answer it, compared as text.
    last_day       TEXT NOT NULL
        CHECK (last_day GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    -- What it is about. No foreign key: the question stays as it is when that is deleted, and a
    -- reader looks whether it is still there.
    transaction_id TEXT,
    item_id        TEXT,
    created_at     INTEGER NOT NULL,
    CHECK (transaction_id IS NULL OR item_id IS NULL)
) STRICT;

-- One token's own, newest first; how many it asked in a day; how many it has open.
CREATE INDEX agent_questions_agent ON agent_questions (agent_id, id);
CREATE INDEX agent_questions_day ON agent_questions (agent_id, created_at);
CREATE INDEX agent_questions_open ON agent_questions (agent_id, last_day);
-- Everyone's open ones, for the app.
CREATE INDEX agent_questions_last_day ON agent_questions (last_day);

-- The answer a person chose, by its place among the question's, counted from 0. The first stands:
-- there is one row for a question, never changed.
CREATE TABLE agent_question_answers (
    question_id TEXT PRIMARY KEY REFERENCES agent_questions (id),
    place       INTEGER NOT NULL CHECK (place >= 0),
    member_id   TEXT NOT NULL REFERENCES members (id),
    answered_at INTEGER NOT NULL
) STRICT;

CREATE TRIGGER agent_question_answers_is_one_of_them BEFORE INSERT ON agent_question_answers
WHEN NOT EXISTS (
    SELECT 1 FROM agent_questions
    WHERE id = NEW.question_id AND NEW.place < json_array_length(answers_json)
)
BEGIN
    SELECT RAISE(ABORT, 'the answer is none of the question''s');
END;

-- Without it, INSERT OR REPLACE would change an answer and wake no trigger below.
CREATE TRIGGER agent_question_answers_first_stands BEFORE INSERT ON agent_question_answers
WHEN EXISTS (SELECT 1 FROM agent_question_answers WHERE question_id = NEW.question_id)
BEGIN
    SELECT RAISE(ABORT, 'the question is answered already');
END;

-- The same for a question, whose answers could be turned round under the one chosen, and for the
-- reports, which 0069 left without it.
CREATE TRIGGER agent_questions_first_stands BEFORE INSERT ON agent_questions
WHEN EXISTS (SELECT 1 FROM agent_questions WHERE id = NEW.id)
BEGIN
    SELECT RAISE(ABORT, 'agent_questions is append-only');
END;

CREATE TRIGGER agent_reports_first_stands BEFORE INSERT ON agent_reports
WHEN EXISTS (SELECT 1 FROM agent_reports WHERE id = NEW.id)
BEGIN
    SELECT RAISE(ABORT, 'agent_reports is append-only');
END;

CREATE TRIGGER agent_questions_no_update BEFORE UPDATE ON agent_questions
BEGIN
    SELECT RAISE(ABORT, 'agent_questions is append-only');
END;

CREATE TRIGGER agent_questions_no_delete BEFORE DELETE ON agent_questions
BEGIN
    SELECT RAISE(ABORT, 'agent_questions is append-only');
END;

CREATE TRIGGER agent_question_answers_no_update BEFORE UPDATE ON agent_question_answers
BEGIN
    SELECT RAISE(ABORT, 'agent_question_answers is append-only');
END;

CREATE TRIGGER agent_question_answers_no_delete BEFORE DELETE ON agent_question_answers
BEGIN
    SELECT RAISE(ABORT, 'agent_question_answers is append-only');
END;

"""Tests for api_grows.py: which changes to the API a client of the last release can take."""

import contextlib
import copy
import io
import json
import subprocess
import tempfile
import unittest
from collections.abc import Callable
from pathlib import Path

import api_grows

type Change = Callable[[dict], object]

TEXT = {"type": "string"}
READ_THING = {"application/json": {"schema": {"$ref": "#/components/schemas/Thing"}}}
SEND_THING = {"application/json": {"schema": {"$ref": "#/components/schemas/NewThing"}}}


def tagged(kind: str) -> dict:
    """Return one kind of a tagged answer."""
    return {
        "type": "object",
        "required": ["kind"],
        "properties": {"kind": {"type": "string", "enum": [kind]}},
    }


SCHEMAS = {
    "Thing": {
        "type": "object",
        "required": ["id", "note", "state", "by", "parts"],
        "properties": {
            "id": {"type": "string", "format": "uuid"},
            "note": {"type": ["string", "null"]},
            "nick": TEXT,
            "state": {"$ref": "#/components/schemas/State"},
            "by": {"oneOf": [tagged("member"), tagged("system")]},
            "parts": {"type": "array", "items": {"$ref": "#/components/schemas/Thing"}},
        },
    },
    "State": {
        "oneOf": [
            {"type": "string", "enum": ["open"], "description": "Open."},
            {"type": "string", "enum": ["shut"]},
        ]
    },
    "NewThing": {
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": {"type": "string", "maxLength": 64},
            "size": {"type": ["integer", "null"], "default": 3},
            "state": {"$ref": "#/components/schemas/State"},
        },
    },
}
LIMIT = {"type": "integer", "minimum": 1, "maximum": 200}
LIST = {
    "operationId": "listThings",
    "security": [{"bearer": []}],
    "parameters": [
        {"in": "query", "name": "limit", "required": False, "schema": LIMIT},
        {"in": "query", "name": "kind", "required": True, "schema": TEXT},
    ],
    "responses": {"200": {"description": "Things.", "content": READ_THING}},
}
CREATE = {
    "operationId": "createThing",
    "security": [{"bearer": []}],
    "requestBody": {"required": True, "content": SEND_THING},
    "responses": {"201": {"description": "Made."}},
}
# A read and a write, with every form of schema coffer uses.
API = {
    "paths": {"/things": {"get": LIST, "post": CREATE}},
    "components": {"schemas": SCHEMAS},
}


def schema(name: str, change: Change) -> Change:
    """Return `change` made to the schema `name`."""
    return lambda api: change(api["components"]["schemas"][name])


def field(name: str, of: str, change: Change) -> Change:
    """Return `change` made to the field `of` of the schema `name`."""
    return schema(name, lambda it: change(it["properties"][of]))


def operation(method: str, change: Change) -> Change:
    """Return `change` made to one operation."""
    return lambda api: change(api["paths"]["/things"][method])


def limit(**changed: object) -> Change:
    """Return a change to what the first parameter accepts."""
    return operation("get", lambda it: it["parameters"][0]["schema"].update(changed))


def add_field(name: str, *, required: bool) -> Change:
    """Return the addition of a field to the schema `name`."""

    def change(it: dict) -> None:
        it["properties"]["more"] = TEXT
        if required:
            it["required"].append("more")

    return schema(name, change)


def add_parameter(*, required: bool) -> Change:
    """Return the addition of a parameter."""
    new = {"in": "query", "name": "q", "required": required, "schema": TEXT}
    return operation("get", lambda it: it["parameters"].append(new))


def as_one_enum(it: dict) -> None:
    """Write the enum as one list, which says the same."""
    it.clear()
    it.update(type="string", enum=["open", "shut"])


def changed_api(change: Change) -> dict:
    """Return the API with `change`."""
    new = copy.deepcopy(API)
    change(new)
    return new


NULL_OR_STATE = {"oneOf": [{"$ref": "#/components/schemas/State"}, {"type": "null"}]}
UNTAGGED = {"type": "object", "required": ["who"], "properties": {"who": TEXT}}

GROWS: dict[str, Change] = {
    "nothing": lambda _: None,
    "an operation": lambda api: api["paths"].update({"/more": api["paths"]["/things"]}),
    "a description": schema("Thing", lambda it: it.update(description="Better words.")),
    "an answer field": add_field("Thing", required=False),
    "an answer field that is always there": add_field("Thing", required=True),
    "a field now always there": schema("Thing", lambda it: it["required"].append("nick")),
    "a field never null now": field("Thing", "note", lambda it: it.update(type="string")),
    "a value of an enum": schema(
        "State", lambda it: it["oneOf"].append({"type": "string", "enum": ["lost"]})
    ),
    "the same enum written as one list": schema("State", as_one_enum),
    "a tagged kind": field("Thing", "by", lambda it: it["oneOf"].append(tagged("agent"))),
    "an optional parameter": add_parameter(required=False),
    "a parameter now optional": operation(
        "get", lambda it: it["parameters"][1].update(required=False)
    ),
    "a wider parameter": limit(minimum=0, maximum=500),
    "an optional request field": add_field("NewThing", required=False),
    "a longer text": field("NewThing", "name", lambda it: it.update(maxLength=100)),
    "an error status": operation(
        "post", lambda it: it["responses"].update({"429": {"description": "Later."}})
    ),
}

BREAKS: dict[str, tuple[Change, str]] = {
    "an operation removed": (
        lambda api: api["paths"]["/things"].pop("post"),
        "POST /things: removed",
    ),
    "a path removed": (lambda api: api["paths"].clear(), "GET /things: removed"),
    "an operation renamed": (
        operation("get", lambda it: it.update(operationId="allThings")),
        "GET /things: operationId changed",
    ),
    "another credential": (
        operation("get", lambda it: it.update(security=[{"other": []}])),
        "GET /things: security changed",
    ),
    "an answer field removed": (
        schema("Thing", lambda it: it["properties"].pop("nick")),
        "GET /things 200.nick: removed",
    ),
    "a field that may now be null": (
        field("Thing", "id", lambda it: it.update(type=["string", "null"])),
        "GET /things 200.id: may now be null",
    ),
    "a reference that may now be null": (
        schema("Thing", lambda it: it["properties"].update(state=NULL_OR_STATE)),
        "GET /things 200.state: may now be null",
    ),
    "a field no longer always there": (
        schema("Thing", lambda it: it["required"].remove("id")),
        "GET /things 200.id: no longer always there",
    ),
    "a field of another type": (
        field("Thing", "nick", lambda it: it.update(type="integer")),
        "GET /things 200.nick: its type changed",
    ),
    "a field of another format": (
        field("Thing", "id", lambda it: it.update(format="date")),
        "GET /things 200.id: format changed",
    ),
    "a value of an enum removed": (
        schema("State", lambda it: it["oneOf"].pop()),
        "GET /things 200.state: values removed: shut",
    ),
    "an answer without its body": (
        operation("get", lambda it: it["responses"]["200"].pop("content")),
        "GET /things 200 application/json: removed",
    ),
    "another success": (
        operation("post", lambda it: it["responses"].update({"202": {"description": "Later."}})),
        "POST /things 202: a new kind of success",
    ),
    "a kind nothing tells apart": (
        field("Thing", "by", lambda it: it["oneOf"].append(UNTAGGED)),
        "GET /things 200.by: a new shape no field tells apart",
    ),
    "a parameter removed": (
        operation("get", lambda it: it["parameters"].pop(0)),
        "GET /things parameter limit: removed",
    ),
    "a parameter newly required": (
        operation("get", lambda it: it["parameters"][0].update(required=True)),
        "GET /things parameter limit: newly required",
    ),
    "a new required parameter": (
        add_parameter(required=True),
        "GET /things parameter q: newly required",
    ),
    "a lower most": (limit(maximum=100), "GET /things parameter limit: maximum changed"),
    "a higher least": (limit(minimum=2), "GET /things parameter limit: minimum changed"),
    "a request field removed": (
        schema("NewThing", lambda it: it["properties"].pop("size")),
        "POST /things request.size: removed",
    ),
    "a request field newly required": (
        schema("NewThing", lambda it: it["required"].append("size")),
        "POST /things request.size: newly required",
    ),
    "a new required request field": (
        add_field("NewThing", required=True),
        "POST /things request.more: newly required",
    ),
    "a request field without null": (
        field("NewThing", "size", lambda it: it.update(type="integer")),
        "POST /things request.size: null is no longer accepted",
    ),
    "a request field with a new limit": (
        field("NewThing", "size", lambda it: it.update(maximum=9)),
        "POST /things request.size: maximum changed",
    ),
    "another default": (
        field("NewThing", "size", lambda it: it.update(default=4)),
        "POST /things request.size: its default changed",
    ),
    "a keyword this script doesn't know": (
        field("NewThing", "name", lambda it: it.update(contentEncoding="base64")),
        "POST /things request.name: contentEncoding changed",
    ),
}


class Compared(unittest.TestCase):
    """What the comparison of two documents says."""

    def test_an_api_may_grow(self) -> None:
        """An addition a client can ignore breaks nothing."""
        for what, change in GROWS.items():
            with self.subTest(what):
                found = api_grows.Comparison(API, changed_api(change)).problems()
                self.assertEqual(found, [])

    def test_what_a_client_relies_on_stays(self) -> None:
        """Each change is refused, saying where it is."""
        for what, (change, problem) in BREAKS.items():
            with self.subTest(what):
                found = api_grows.Comparison(API, changed_api(change)).problems()
                self.assertIn(problem, found)

    def test_the_committed_document_is_read(self) -> None:
        """The real document holds no form that makes it differ from itself."""
        text = (api_grows.ROOT / api_grows.DOCUMENT).read_text(encoding="utf-8")
        found = api_grows.Comparison(json.loads(text), json.loads(text)).problems()
        self.assertEqual(found, [])


class Checkout(unittest.TestCase):
    """The whole check, in a temporary git repository."""

    def setUp(self) -> None:
        """Start with an empty repository."""
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.git("init", "--quiet")

    def git(self, *args: str) -> None:
        """Run git in the checkout, unsigned and under a made-up name."""
        identity = ("-c", "user.name=t", "-c", "user.email=t@example.com")
        unsigned = ("-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false")
        subprocess.run(
            ["git", *identity, *unsigned, *args],
            cwd=self.root,
            check=True,
            stdout=subprocess.DEVNULL,
        )

    def commit(self, change: Change, *tags: str) -> None:
        """Commit the document with `change`, tagged."""
        path = self.root / api_grows.DOCUMENT
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(changed_api(change)), encoding="utf-8")
        self.git("add", ".")
        self.git("commit", "--quiet", "--allow-empty", "--message", "change")
        for tag in tags:
            self.git("tag", tag)

    def check(self) -> tuple[int, str]:
        """Run the check; return its exit code and what it printed."""
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = api_grows.main(self.root)
        return code, out.getvalue()

    def test_compares_with_the_highest_release_before_this_commit(self) -> None:
        """Neither a pre-release, nor a lower number, nor this commit's own tag is it."""
        without_nick = schema("Thing", lambda it: it["properties"].pop("nick"))
        self.commit(without_nick, "v0.9.0")
        self.commit(lambda _: None, "v0.10.0")
        self.commit(without_nick, "v0.11.0-rc.1")
        self.commit(without_nick, "v0.11.0")
        code, said = self.check()
        self.assertEqual(code, 1)
        self.assertIn("breaks clients of v0.10.0: GET /things 200.nick: removed", said)

    def test_passes_when_the_api_only_grew(self) -> None:
        """An addition since the release is fine."""
        self.commit(lambda _: None, "v0.1.0")
        self.commit(add_field("Thing", required=False))
        self.assertEqual(self.check()[0], 0)

    def test_fails_without_a_release_to_compare_with(self) -> None:
        """A checkout made without tags must not pass."""
        self.commit(lambda _: None)
        code, said = self.check()
        self.assertEqual(code, 1)
        self.assertIn("no release tag", said)


if __name__ == "__main__":
    unittest.main()

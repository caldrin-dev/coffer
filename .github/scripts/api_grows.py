"""Refuse a change to `/api/v1` that an app or agent written for the last release can't take.

Compares docs/api/openapi.json with the one of the last release: the highest vX.Y.Z tag among
the ancestors of HEAD, HEAD's own tags left out. Allowed: new operations, new optional
parameters and request fields, new answer fields, new values of an enum, new kinds of a tagged
answer, new error statuses that answer the shared problem body, and accepting more in a request.
A client must accept an enum value or a kind it doesn't know. Everything else is refused, a
schema keyword this script doesn't know included. What must break goes to `/api/v2`.
Descriptions and examples are not compared.

It intersects no schemas: constraints laid on one another (beside a `$ref`, or in the parts of an
`allOf`) that name the same property or keyword differently are refused as unreadable, as are
alternatives no fixed field tells apart and a reference cycle through composition. It may also
refuse a change a client could take; a person then decides.

Usage: api_grows.py
"""

import json
import re
import subprocess
import sys
from collections.abc import Iterator
from itertools import combinations
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
DOCUMENT = "docs/api/openapi.json"
RELEASE = re.compile(r"v(\d+)\.(\d+)\.(\d+)", re.ASCII)
METHODS = ("get", "put", "post", "delete", "options", "head", "patch", "trace")
FIRST_ERROR = 400
# What every error answers, so a new error status is one a client can already read.
PROBLEM_MEDIA = "application/problem+json"
PROBLEM_SCHEMA = {"$ref": "#/components/schemas/ProblemBody"}
UNIONS = ("oneOf", "anyOf")

# Keywords that say nothing about which values are valid.
NOTES = {"description", "title", "example", "examples", "deprecated", "$comment", "summary"}
LEAST = ("minimum", "exclusiveMinimum", "minLength", "minItems")
MOST = ("maximum", "exclusiveMaximum", "maxLength", "maxItems")
# Keywords compared by a rule of their own; any other has to stay exactly as it was.
RULED = {
    *LEAST,
    *MOST,
    "type",
    "enum",
    "properties",
    "required",
    "items",
    "additionalProperties",
    *UNIONS,
    "default",
    "nullable",
}

type Schema = dict[str, object]


class UnreadableError(Exception):
    """There is no release to compare with, or a document isn't one this script reads."""


class Document:
    """An OpenAPI document whose schemas are read in one form, however they were written."""

    def __init__(self, document: Schema) -> None:
        """Keep `document`, already parsed."""
        self.document = document

    def resolve(self, node: Schema) -> Schema:
        """Return `node` with its references and `allOf` parts laid into it."""
        return self.flatten(node, frozenset())[0]

    def flatten(self, node: Schema, seen: frozenset[str]) -> tuple[Schema, frozenset[str]]:
        """Return `node` as one set of keywords, and the references followed to make it.

        `seen` holds those followed on the way to `node`: meeting one again is a cycle.
        """
        out = {key: value for key, value in node.items() if key not in {*NOTES, "$ref", "allOf"}}
        parts = [(part, seen) for part in node.get("allOf", [])]
        if "$ref" in node:
            ref = node["$ref"]
            if not isinstance(ref, str) or not ref.startswith("#/"):
                msg = f"unreadable reference: {ref!r}"
                raise UnreadableError(msg)
            if ref in seen:
                msg = f"{ref} refers to itself through composition"
                raise UnreadableError(msg)
            target: object = self.document
            for name in ref[2:].split("/"):
                target = target[name.replace("~1", "/").replace("~0", "~")]
            parts.append((target, seen | {ref}))
        followed = seen
        for part, on_the_way in parts:
            flat, more = self.flatten(part, on_the_way)
            out = merged(out, flat)
            followed |= more
        return out, followed

    def read(self, node: Schema, seen: frozenset[str] = frozenset()) -> Schema:
        """Return `node` flattened, with one way of saying each thing.

        `nullable` holds whether null is valid, `type` is a sorted list without it, and
        alternatives that are all enums become one enum.
        """
        schema, seen = self.flatten(node, seen)
        types = schema.pop("type", [])
        types = {types} if isinstance(types, str) else set(types)
        unions = [union for union in UNIONS if union in schema]
        if len(unions) > 1:
            msg = "oneOf beside anyOf"
            raise UnreadableError(msg)
        union = unions[0] if unions else UNIONS[0]
        choices = schema.pop(union, [])
        kept = [c for c in choices if self.flatten(c, seen)[0].get("type") != "null"]
        schema["nullable"] = (
            bool(schema.get("nullable", False)) or "null" in types or len(kept) < len(choices)
        )
        if types - {"null"}:
            schema["type"] = sorted(types - {"null"})
        return self.with_choices(schema, union, kept, seen)

    def with_choices(
        self, schema: Schema, union: str, choices: list[Schema], seen: frozenset[str]
    ) -> Schema:
        """Return `schema` with its alternatives folded in where they are only one thing."""
        if not choices:
            return schema
        read = [self.read(choice, seen) for choice in choices]
        nullable = schema["nullable"] or any(choice["nullable"] for choice in read)
        if len(read) == 1:
            return {**merged(without_null(schema), without_null(read[0])), "nullable": nullable}
        if all(set(choice) == {"type", "enum", "nullable"} for choice in read):
            values = [value for choice in read for value in choice["enum"]]
            if union == "oneOf" and len(set(values)) < len(values):
                msg = f"a value matches more than one alternative of: {values}"
                raise UnreadableError(msg)
            types = sorted({kind for choice in read for kind in choice["type"]})
            values = list(dict.fromkeys(values))
            return {**schema, "type": types, "enum": values, "nullable": nullable}
        for one, other in combinations([self.fixed(choice) for choice in choices], 2):
            shared = one.keys() & other.keys()
            if shared and all(one[name] == other[name] for name in shared):
                msg = f"two alternatives are not told apart by {', '.join(sorted(shared))}"
                raise UnreadableError(msg)
        return {**schema, union: choices}

    def fixed(self, choice: Schema) -> dict[str, object]:
        """Return the fields `choice` always has with one fixed value, and those values."""
        schema = self.read(choice)
        found = {}
        for name in schema.get("required", []):
            # Not `read`: a field may hold the very union it tells apart.
            values = self.resolve(schema.get("properties", {}).get(name, {})).get("enum", [])
            if len(values) == 1:
                found[name] = values[0]
        return found

    def tags(self, choices: list[Schema]) -> set[str]:
        """Return the fields every one of `choices` always has with one fixed value."""
        found = [set(self.fixed(choice)) for choice in choices]
        return set.intersection(*found) if found else set()


def merged(one: Schema, other: Schema) -> Schema:
    """Return a schema asking what both ask, where that needs no intersecting of schemas."""
    for closed, open_ in ((one, other), (other, one)):
        if (
            "additionalProperties" in closed
            and "properties" in open_
            and open_["properties"] != closed.get("properties")
        ):
            msg = "cannot combine additionalProperties with the properties of another part"
            raise UnreadableError(msg)
    out = {**other, **one}
    for key in one.keys() & other.keys():
        if key == "required":
            out[key] = sorted({*one[key], *other[key]})
        elif key == "properties":
            for name in one[key].keys() & other[key].keys():
                if without_notes(one[key][name]) != without_notes(other[key][name]):
                    msg = f"cannot combine two definitions of properties {name}"
                    raise UnreadableError(msg)
            out[key] = {**other[key], **one[key]}
        elif one[key] != other[key]:
            msg = f"cannot combine two values of {key}"
            raise UnreadableError(msg)
    return out


def without_notes(schema: Schema) -> Schema:
    """Return `schema` without the keywords that say nothing about which values are valid."""
    return {key: value for key, value in schema.items() if key not in NOTES}


def without_null(schema: Schema) -> Schema:
    """Return a read `schema` without whether it takes null, which alternatives decide."""
    return {key: value for key, value in schema.items() if key != "nullable"}


class Comparison:
    """What changed between two documents that a client of the older one can't take."""

    def __init__(self, old: Schema, new: Schema) -> None:
        """Compare `old`, the released document, with `new`."""
        self.old = Document(old)
        self.new = Document(new)
        self.open: set[tuple[str, str, bool]] = set()

    def problems(self) -> list[str]:
        """Return a line for each breaking change, without repeats."""
        return list(dict.fromkeys(self.paths()))

    def paths(self) -> Iterator[str]:
        """Compare every operation of the older document."""
        new_paths = self.new.document["paths"]
        for path, item in self.old.document["paths"].items():
            for method in METHODS:
                if method not in item:
                    continue
                at = f"{method.upper()} {path}"
                now = new_paths.get(path, {})
                if method in now:
                    yield from self.operation(at, whole(item, method), whole(now, method))
                else:
                    yield f"{at}: removed"

    def operation(self, at: str, old: Schema, new: Schema) -> Iterator[str]:
        """Compare one operation."""
        for key in ("operationId", "security"):
            if old.get(key) != new.get(key):
                yield f"{at}: {key} changed"
        yield from self.parameters(at, old, new)
        yield from self.request_body(at, old.get("requestBody", {}), new.get("requestBody", {}))
        yield from self.responses(at, old["responses"], new["responses"])

    def parameters(self, at: str, old: Schema, new: Schema) -> Iterator[str]:
        """Compare what an operation takes in its path, query and headers."""

        def named(document: Document, operation: Schema) -> dict[tuple[str, str], Schema]:
            found = [document.resolve(parameter) for parameter in operation["parameters"]]
            return {(one["in"], one["name"]): one for one in found}

        before, after = named(self.old, old), named(self.new, new)
        for key, parameter in after.items():
            was_required = key in before and before[key].get("required", False)
            if parameter.get("required", False) and not was_required:
                yield f"{at} parameter {key[1]}: newly required"
        for key, parameter in before.items():
            where = f"{at} parameter {key[1]}"
            if key not in after:
                yield f"{where}: removed"
                continue
            for how in ("style", "explode"):
                if parameter.get(how) != after[key].get(how):
                    yield f"{where}: {how} changed"
            yield from self.schema(where, parameter["schema"], after[key]["schema"], sent=True)

    def request_body(self, at: str, old: Schema, new: Schema) -> Iterator[str]:
        """Compare the body an operation takes."""
        before, after = self.old.resolve(old), self.new.resolve(new)
        if after.get("required", False) and not before.get("required", False):
            yield f"{at} request body: newly required"
        yield from self.content(
            f"{at} request", before.get("content", {}), after.get("content", {}), sent=True
        )

    def responses(self, at: str, old: Schema, new: Schema) -> Iterator[str]:
        """Compare an operation's answers. An error may be added if it has the shared body."""
        for status in sorted(new.keys() - old.keys()):
            if not (status.isdigit() and int(status) >= FIRST_ERROR):
                yield f"{at} {status}: a new kind of success"
                continue
            content = self.new.resolve(new[status]).get("content", {})
            if set(content) != {PROBLEM_MEDIA} or content[PROBLEM_MEDIA].get("schema") != (
                PROBLEM_SCHEMA
            ):
                yield f"{at} {status}: not the shared problem body"
        for status, answer in old.items():
            where = f"{at} {status}"
            if status not in new:
                yield f"{where}: removed"
                continue
            before, after = self.old.resolve(answer), self.new.resolve(new[status])
            yield from self.headers(where, before.get("headers", {}), after.get("headers", {}))
            yield from self.content(
                where, before.get("content", {}), after.get("content", {}), sent=False
            )

    def headers(self, at: str, old: Schema, new: Schema) -> Iterator[str]:
        """Compare the headers an answer carries."""
        for name, header in old.items():
            where = f"{at} header {name}"
            if name in new:
                before, after = self.old.resolve(header), self.new.resolve(new[name])
                yield from self.schema(where, before["schema"], after["schema"], sent=False)
            else:
                yield f"{where}: removed"

    def content(self, at: str, old: Schema, new: Schema, *, sent: bool) -> Iterator[str]:
        """Compare bodies by media type. An answer may not gain one: a client can't read it."""
        if not sent:
            for media in sorted(new.keys() - old.keys()):
                yield f"{at} {media}: a new media type"
        for media, body in old.items():
            if media in new:
                yield from self.schema(at, body["schema"], new[media]["schema"], sent=sent)
            else:
                yield f"{at} {media}: removed"

    def schema(self, at: str, old: Schema, new: Schema, *, sent: bool) -> Iterator[str]:
        """Compare two schemas: `sent` by the client, or read by it in an answer."""
        pair = (json.dumps(old, sort_keys=True), json.dumps(new, sort_keys=True), sent)
        if pair in self.open:
            # A schema inside itself: this pair is being compared already.
            return
        self.open.add(pair)
        try:
            before, after = self.old.read(old), self.new.read(new)
            yield from self.values(at, before, after, sent=sent)
            yield from self.bounds(at, before, after, sent=sent)
            yield from self.fields(at, before, after, sent=sent)
            yield from self.nested(at, before, after, sent=sent)
            yield from self.choices(at, before, after, sent=sent)
        finally:
            self.open.discard(pair)

    @staticmethod
    def values(at: str, old: Schema, new: Schema, *, sent: bool) -> Iterator[str]:
        """Compare which plain values are valid."""
        wide, narrow = (new, old) if sent else (old, new)
        if narrow["nullable"] and not wide["nullable"]:
            yield f"{at}: {'null is no longer accepted' if sent else 'may now be null'}"
        # Without a type, every type is valid.
        if "type" in wide and not set(narrow.get("type", ["any"])) <= set(wide["type"]):
            yield f"{at}: its type changed"
        if "enum" in old and "enum" in new:
            if gone := [value for value in old["enum"] if value not in new["enum"]]:
                yield f"{at}: values removed: {', '.join(map(str, gone))}"
        elif "enum" in new:
            yield f"{at}: now a fixed list of values"
        elif "enum" in old and not sent:
            yield f"{at}: no longer a fixed list of values"

    @staticmethod
    def bounds(at: str, old: Schema, new: Schema, *, sent: bool) -> Iterator[str]:
        """Compare limits, defaults and every keyword without a rule of its own."""
        wide, narrow = (new, old) if sent else (old, new)
        for bound in (*LEAST, *MOST):
            if bound not in wide:
                continue
            sign = 1 if bound in LEAST else -1
            if bound not in narrow or sign * narrow[bound] < sign * wide[bound]:
                yield f"{at}: {bound} changed"
        if sent and "default" in old and old["default"] != new.get("default"):
            yield f"{at}: its default changed"
        for key in sorted((old.keys() | new.keys()) - RULED):
            if old.get(key) != new.get(key) and not (sent and key not in new):
                yield f"{at}: {key} changed"

    def fields(self, at: str, old: Schema, new: Schema, *, sent: bool) -> Iterator[str]:
        """Compare an object's fields."""
        before, after = old.get("properties", {}), new.get("properties", {})
        needed, needed_now = set(old.get("required", [])), set(new.get("required", []))
        if sent:
            for name in sorted(needed_now - needed):
                yield f"{at}.{name}: newly required"
        else:
            for name in sorted((needed - needed_now) & after.keys()):
                yield f"{at}.{name}: no longer always there"
        for name, field in before.items():
            if name in after:
                yield from self.schema(f"{at}.{name}", field, after[name], sent=sent)
            else:
                yield f"{at}.{name}: removed"

    def nested(self, at: str, old: Schema, new: Schema, *, sent: bool) -> Iterator[str]:
        """Compare what a list or a map holds."""
        for key, mark in (("items", "[]"), ("additionalProperties", ".*")):
            before, after = old.get(key, True), new.get(key, True)
            if isinstance(before, dict) and isinstance(after, dict):
                yield from self.schema(f"{at}{mark}", before, after, sent=sent)
            elif before != after and not (sent and after is True):
                yield f"{at}{mark}: changed"

    def choices(self, at: str, old: Schema, new: Schema, *, sent: bool) -> Iterator[str]:
        """Compare alternatives: each old one needs a new one that takes its place."""
        was, now = (next((u for u in UNIONS if u in side), None) for side in (old, new))
        if was != now:
            if was and now:
                yield f"{at}: {was} became {now}"
            else:
                yield f"{at}: {'now' if now else 'no longer'} one of several shapes"
            return
        before, after = old.get(was, []), new.get(now, [])
        replaced = set()
        for number, choice in enumerate(before, start=1):
            tries = [list(self.schema(at, choice, other, sent=sent)) for other in after]
            fitting = [index for index, found in enumerate(tries) if not found]
            replaced.update(fitting)
            if not fitting:
                closest = "; ".join(min(tries, key=len))
                yield f"{at}: shape {number} of {len(before)} changed ({closest})"
        if sent and now == "anyOf":
            return
        tags = self.old.tags(before)
        # Under `oneOf` an added alternative that nothing tells apart can take an old one's values.
        grown = now == "oneOf" and len(after) > len(before)
        for index, choice in enumerate(after):
            if (grown or index not in replaced) and not tags & self.new.tags([choice]):
                yield f"{at}: a new shape no field tells apart"


def whole(item: Schema, method: str) -> Schema:
    """Return an operation with the parameters its path declares for all of them."""
    operation = item[method]
    shared = [*item.get("parameters", []), *operation.get("parameters", [])]
    return {**operation, "parameters": shared}


def git(root: Path, *args: str) -> str:
    """Return what git prints; its errors go to the log."""
    return subprocess.run(
        ["git", *args], cwd=root, check=True, stdout=subprocess.PIPE, text=True
    ).stdout


def last_release(root: Path) -> str:
    """Return the highest release tag before HEAD: a pre-release promises nothing."""
    tags = git(root, "tag", "--merged", "HEAD", "--no-contains", "HEAD").splitlines()
    matches = [match for tag in tags if (match := RELEASE.fullmatch(tag))]
    if not matches:
        msg = "there is no release tag before this commit; was the checkout made without tags?"
        raise UnreadableError(msg)
    return max(matches, key=lambda match: tuple(map(int, match.groups())))[0]


def main(root: Path = ROOT) -> int:
    """Compare the two documents; return the exit code."""
    try:
        release = last_release(root)
        old = json.loads(git(root, "show", f"refs/tags/{release}:{DOCUMENT}"))
        new = json.loads((root / DOCUMENT).read_text(encoding="utf-8"))
        problems = Comparison(old, new).problems()
    except (UnreadableError, subprocess.CalledProcessError, OSError, ValueError, KeyError) as err:
        print(f"::error::{DOCUMENT} could not be compared: {err!r}")
        return 1
    for problem in problems:
        print(f"::error file={DOCUMENT}::breaks clients of {release}: {problem}")
    if problems:
        return 1
    print(f"{DOCUMENT} only adds to that of {release}.")
    return 0


if __name__ == "__main__":
    sys.exit(main())

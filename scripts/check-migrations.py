#!/usr/bin/env python3
"""Whether the version before could go on with the database after a migration. That is what
`scripts/deploy.sh rollback` counts on, and during an upgrade both versions run at once.

    scripts/check-migrations.py                all migrations from 0029 on
    scripts/check-migrations.py --since v0.9.0 also that none of that version was changed
    scripts/check-migrations.py --test         checks itself

Only statements of a short list are taken: they add something that the program before does
not know. Everything else takes two releases: first nobody uses it, then it is removed.

Where a person has made sure that the version before goes on, for example because a rule only
becomes looser, the statement gets a comment with the reason. The reasons are shown:

    -- The version before goes on: it never writes this column."""

import pathlib
import re
import subprocess
import sys

FOLDER = pathlib.Path(__file__).resolve().parent.parent / "migrations"
FIRST = 29
NAME = r'((?:"?\w+"?\.)?"?\w+"?)'


def statements(text):
    """Each with the reason for an exception, if there is one. Without other comments. What
    stands in quotes stays together."""
    token = re.compile(r"--[^\n]*|/\*.*?\*/|'(?:[^']|'')*'|\"[^\"]*\"|(\$\w*\$).*?\1|;|[^;'\"$/-]+|.", re.S)
    now, reason = "", None
    for found in token.finditer(text):
        part = found[0]
        if part.startswith(("--", "/*")):
            now += " "
            if given := re.match(r"-- The version before goes on: (\S.*)", part):
                reason = given[1]
        # Such a function has its statements without quotes, up to its END.
        elif part == ";" and re.search(r"\bBEGIN ATOMIC\b", now, re.I) and not re.search(r"\bEND\s*$", now, re.I):
            now += " "
        elif part == ";":
            yield now, reason
            now, reason = "", None
        elif found[1]:
            now += " $$ "  # the text of a function
        else:
            now += part
    yield now, reason


def parts(text):
    """What stands between commas outside of brackets and quotes."""
    depth, quoted, now = 0, False, ""
    for letter in text:
        quoted ^= letter == "'"
        depth += (letter == "(") - (letter == ")") if not quoted else 0
        if letter == "," and not depth and not quoted:
            yield now.strip()
            now = ""
        else:
            now += letter
    yield now.strip()


def problems(text, exceptions=None):
    tables, columns, functions = set(), {}, set()
    for statement, reason in statements(text):
        statement = " ".join(statement.split())
        if statement and (why := problem(statement, tables, columns, functions)):
            if not reason:
                yield f"{why}: {statement[:110]}"
            elif exceptions is not None:
                exceptions.append(f"{reason} ({statement[:60]})")


def problem(statement, tables, columns, functions):
    """`tables`, `columns` and `functions` are those that this file has added."""
    def starts(pattern):
        return re.match(pattern, statement, re.I)

    if made := starts(rf"CREATE TABLE (?:IF NOT EXISTS )?{NAME}"):
        tables.add(made[1].lower())
        return None
    if index := starts(rf"CREATE (UNIQUE )?INDEX .*?\bON (?:ONLY )?{NAME}"):
        if index[1] and index[2].lower() not in tables:
            return "may refuse what the version before writes"
        return None
    if trigger := starts(rf"CREATE (?:OR REPLACE )?(?:CONSTRAINT )?TRIGGER .*?\bON {NAME}"):
        return None if trigger[1].lower() in tables else "changes what the version before writes"
    if policy := starts(rf"CREATE POLICY .*?\bON {NAME}"):
        return None if policy[1].lower() in tables else "changes what the version before sees"
    if made := starts(rf"CREATE FUNCTION {NAME}"):
        functions.add(made[1].lower())
        return None
    if taken := starts(r"REVOKE EXECUTE ON FUNCTION (.*) FROM PUBLIC$"):
        return None if {name.lower() for name in parts(taken[1])} <= functions else "takes a right away"
    if taken := starts(rf"REVOKE [A-Z, ]+ ON (?:TABLE )?{NAME} FROM \w+$"):
        return None if taken[1].lower() in tables else "takes a right away"
    # PostgreSQL itself refuses to replace a view or a function by one with other columns.
    if starts(r"CREATE (OR REPLACE )?(VIEW|FUNCTION)\b") or starts(r"CREATE (SCHEMA|TYPE|SEQUENCE|DOMAIN)\b"):
        return None
    if starts(r"(GRANT|COMMENT ON|INSERT INTO)\b") or starts(r"ALTER TYPE \S+ ADD VALUE\b"):
        return None
    if changed := starts(rf"UPDATE {NAME}(?: \w+)? SET (.*)"):
        table = changed[1].lower()
        assigned = re.split(r"\b(?:FROM|WHERE)\b", changed[2], maxsplit=1, flags=re.I)[0]
        names = {part.split("=")[0].strip().lower() for part in parts(assigned)}
        return None if table in tables or names <= columns.get(table, set()) else "changes what was there"
    if altered := starts(rf"ALTER TABLE (?:ONLY )?{NAME} (.*)"):
        table = altered[1].lower()
        if table in tables:
            return None
        new = columns.setdefault(table, set())
        actions = list(parts(altered[2]))
        for action in actions:
            if column := re.match(r'ADD COLUMN (?:IF NOT EXISTS )?"?(\w+)', action, re.I):
                new.add(column[1].lower())
                if re.search(r"\bNOT NULL\b", action, re.I) and not re.search(r"\bDEFAULT\b", action, re.I):
                    return "the version before does not fill the column"
        for action in actions:
            if re.match(r"ADD COLUMN\b", action, re.I):
                continue
            # A rule about new columns only: the version before leaves them alone.
            if re.match(r"ADD (CONSTRAINT \w+ )?(CHECK|FOREIGN KEY)\b", action, re.I) and new & set(re.findall(r"\w+", action.lower())):
                continue
            return "the version before may need it as it was"
        return None
    return "not on the list"


def since(tag):
    done = subprocess.run(["git", "diff", "--name-status", "--no-renames", "--diff-filter=MDT", tag, "--", "migrations"],
                          cwd=FOLDER.parent, capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"git does not know {tag}: {done.stderr.strip()}")
    return [f"released with {tag} and changed since: {line.split()[1]}" for line in done.stdout.splitlines()]


def test():
    fine = """CREATE TABLE a.new (id uuid PRIMARY KEY, x text CHECK (x IN ('a;b', 'c')));
        CREATE UNIQUE INDEX ON a.new (x); ALTER TABLE a.new ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
        CREATE POLICY scope ON a.new USING (true); GRANT SELECT ON a.new TO platform_app; INSERT INTO a.new VALUES (1);
        ALTER TABLE a.old ADD COLUMN b boolean NOT NULL DEFAULT false, ADD COLUMN c numeric(10, 2);
        ALTER TABLE a.old ADD CONSTRAINT rule CHECK (NOT b OR c > 0); UPDATE a.old SET b = c > 0, c = 1 WHERE d = 2;
        CREATE INDEX name ON a.old (b) WHERE b; -- DROP TABLE a.old;
        CREATE FUNCTION a.f() RETURNS int LANGUAGE sql AS $$ DELETE FROM a.old; SELECT 1 $$;
        REVOKE EXECUTE ON FUNCTION a.f FROM PUBLIC; REVOKE DELETE, UPDATE ON a.new FROM platform_app;
        CREATE OR REPLACE FUNCTION a.g() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; SELECT 2; END;
        -- The version before goes on: nobody uses it.
        DROP TABLE a.unused;"""
    bad = ["DROP TABLE a.old", "ALTER TABLE a.old DROP COLUMN b", "ALTER TABLE a.old RENAME TO older", "DELETE FROM a.old",
           "ALTER TABLE a.old ADD COLUMN b int NOT NULL", "ALTER TABLE a.old ALTER COLUMN b SET NOT NULL", "TRUNCATE a.old",
           "ALTER TABLE a.old ADD COLUMN b int, DROP COLUMN c", "CREATE UNIQUE INDEX ON a.old (b)", "REVOKE ALL ON a.old FROM x",
           "UPDATE a.old SET b = 1", "ALTER TABLE a.old ADD CHECK (b > 0)", "DO $$ BEGIN DROP TABLE a.old; END $$",
           "CREATE TRIGGER t BEFORE INSERT ON a.old EXECUTE FUNCTION f()", "/* x */ drop view a.v", "CREATE POLICY p ON a.old USING (true)",
           "CREATE TABLE a.new (id int); ALTER TABLE a.old ADD UNIQUE (b)",
           "REVOKE EXECUTE ON FUNCTION a.g FROM PUBLIC",
           "CREATE TABLE a.new (id int); REVOKE DELETE ON a.new, a.old FROM x", "CREATE TABLE a.new (id int); REVOKE DELETE ON a.old FROM x",
           "CREATE FUNCTION a.g() RETURNS int BEGIN ATOMIC SELECT 1; END; DROP TABLE a.old", "-- The version before goes on:\nDROP TABLE a.old",
           "-- The version before goes on: true of this one.\nDROP TABLE a.unused; DROP TABLE a.old"]
    if found := list(problems(fine)):
        sys.exit(f"FAIL  refused: {found}")
    if missed := [text for text in bad if not list(problems(text))]:
        sys.exit(f"FAIL  taken: {missed}")
    print(f"ok    {len(bad)} dangerous statements refused, the others taken")


def main():
    if sys.argv[1:] == ["--test"]:
        return test()
    found = []
    if sys.argv[1:2] == ["--since"] and len(sys.argv) == 3:
        found += since(sys.argv[2])
    elif sys.argv[1:]:
        sys.exit(__doc__)
    files = [file for file in sorted(FOLDER.glob("*.sql")) if int(file.name[:4]) >= FIRST]
    for file in files:
        exceptions = []
        found += [f"{file.name}: {text}" for text in problems(file.read_text(), exceptions)]
        for reason in exceptions:
            print(f"{file.name}: taken, because {reason}")
    if found:
        sys.exit("\n".join(found))
    print(f"The version before can go on after {len(files)} new migrations.")


main()

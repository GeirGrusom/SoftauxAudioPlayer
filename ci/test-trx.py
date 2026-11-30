#!/usr/bin/env python3
"""Runs `cargo test` and writes the results as a TRX file.

    ci/test-trx.py OUTPUT.trx [arguments of cargo test...]

for example

    ci/test-trx.py TestResults/workspace.trx --workspace --locked

The tests run exactly as `cargo test` runs them, with their output shown as
usual, and the script exits with cargo's status. The TRX file is what
`nornheim-upload` reads to record test results in Nornheim.

A test is named `<package>::<module path>::<test>`, with the package's dashes
as underscores. A test in an integration test file is named
`<package>::<file name>::<test>`.

A test says which story, criterion or bug it verifies with a comment above
it, on a line of its own among its attributes and comments:

    // nornheim: SOFT-18/AC2
    #[test]
    fn tap_filled_past_its_capacity_keeps_the_newest_samples() { ... }

Several keys may be given, separated by commas or spaces. They are written to
the TRX file as the test's categories, which Nornheim reads as annotations.

Cargo's plain output is what is read, since the test harness has no stable
machine-readable output. Durations are therefore not known and are left out.
"""

import json
import os
import re
import subprocess
import sys
import uuid
from datetime import datetime, timezone
from xml.sax.saxutils import escape, quoteattr

NAMESPACE = "http://microsoft.com/schemas/VisualStudio/TeamTest/2010"
# Identifiers the TRX format fixes: the unit test type, and the two lists
# every result file has.
UNIT_TEST_TYPE = "13cdc9d9-ddb5-4fa4-a97d-d965ccfc6d4b"
RESULTS_NOT_IN_A_LIST = "8c84fa94-04c1-424b-9868-57a2d4851a1d"
ALL_LOADED_RESULTS = "19431567-8539-422a-85d7-44ee4e166bda"
# Makes a test's identifier the same in every run.
ID_NAMESPACE = uuid.UUID("6f0a3c52-8d0e-4b57-9a54-2f6f0c1d9b11")

RUNNING = re.compile(r"^\s*Running (?:unittests )?(\S+) \((\S+)\)\s*$")
DOC_TESTS = re.compile(r"^\s*Doc-tests (\S+)\s*$")
RESULT = re.compile(r"^test (.+?) \.\.\. (ok|FAILED|ignored)(?:, .*| \(.*)?\s*$")
OUTPUT_OF = re.compile(r"^---- (.+?) stdout ----\s*$")
ANNOTATION = re.compile(r"^\s*//+\s*nornheim:\s*(.+?)\s*$", re.IGNORECASE)
TEST_FUNCTION = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z0-9_]+)\s*[(<]")
OUTCOMES = {"ok": "Passed", "FAILED": "Failed", "ignored": "NotExecuted"}
# Colour and style sequences, which cargo and the test harness write when
# colour is forced, as CI does with CARGO_TERM_COLOR.
STYLING = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")


def split_arguments(arguments):
    """The arguments for cargo, and those after `--` for the test harness."""
    if "--" in arguments:
        at = arguments.index("--")
        return arguments[:at], arguments[at:]
    return arguments, []


def test_binaries(cargo_arguments):
    """Builds the tests and returns, for each test executable, its package's
    name and directory and its target's name and kind."""
    build = subprocess.run(
        ["cargo", "test", "--no-run", "--message-format=json", *cargo_arguments],
        stdout=subprocess.PIPE,
        text=True,
    )
    if build.returncode != 0:
        sys.exit(build.returncode)
    binaries = {}
    for line in build.stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        executable = message.get("executable")
        if message.get("reason") != "compiler-artifact" or not executable:
            continue
        manifest = message["manifest_path"]
        binaries[os.path.realpath(executable)] = {
            # "path+file:///…/crates/player#softaux-player@0.1.0" or
            # "…#0.1.0" when the directory has the package's name.
            "package": package_name(message["package_id"], manifest),
            "directory": os.path.dirname(manifest),
            "target": message["target"]["name"],
            "kind": message["target"]["kind"],
        }
    return binaries


def package_name(package_id, manifest):
    fragment = package_id.rsplit("#", 1)[-1]
    if "@" in fragment:
        return fragment.split("@", 1)[0]
    return os.path.basename(os.path.dirname(manifest))


def annotations_in(directory):
    """The keys each test function of a package is annotated with: a map from
    function name to a list of (source file, keys)."""
    found = {}
    for root, directories, files in os.walk(directory):
        directories[:] = [name for name in directories if name != "target"]
        for name in files:
            if not name.endswith(".rs"):
                continue
            path = os.path.join(root, name)
            with open(path, encoding="utf-8", errors="replace") as source:
                keys = []
                for line in source:
                    annotation = ANNOTATION.match(line)
                    if annotation:
                        keys += re.split(r"[\s,]+", annotation.group(1))
                        continue
                    stripped = line.strip()
                    # Attributes, comments and blank lines between an
                    # annotation and its function keep it pending.
                    if not keys or not stripped or stripped.startswith(("#", "//")):
                        continue
                    function = TEST_FUNCTION.match(line)
                    if function:
                        found.setdefault(function.group(1), []).append((path, keys))
                    keys = []
    return found


def keys_of(annotations, test_path):
    """The annotation keys of a test, given its path within the binary."""
    candidates = annotations.get(test_path.rsplit("::", 1)[-1], [])
    if len(candidates) > 1:
        # The same function name in several files: the one whose file is
        # named by the test's module path.
        modules = test_path.split("::")[:-1]
        narrowed = [
            candidate
            for candidate in candidates
            if any(module in re.split(r"[/\\.]", candidate[0]) for module in modules)
        ]
        candidates = narrowed or candidates
    keys = []
    for _, found in candidates:
        keys += [key for key in found if key and key not in keys]
    return keys


def run_tests(arguments, binaries):
    """Runs the tests, passing their output through, and returns cargo's
    status and the results in the order they were reported."""
    process = subprocess.Popen(
        ["cargo", "test", *arguments],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
    )
    results = []
    by_name = {}
    prefix = None
    annotations = {}
    cache = {}
    output_of = None
    for shown in process.stdout:
        sys.stdout.write(shown)
        sys.stdout.flush()
        line = STYLING.sub("", shown)

        running = RUNNING.match(line)
        doc_tests = DOC_TESTS.match(line)
        if running or doc_tests:
            output_of = None
            by_name = {}
            if running:
                binary = binaries.get(os.path.realpath(running.group(2)))
                if binary is None:
                    prefix, annotations = os.path.basename(running.group(2)), {}
                    continue
                package = binary["package"].replace("-", "_")
                directory = binary["directory"]
                is_unit = bool({"lib", "bin", "rlib", "cdylib", "proc-macro"} & set(binary["kind"]))
                prefix = package if is_unit else f"{package}::{binary['target']}"
                if directory not in cache:
                    cache[directory] = annotations_in(directory)
                annotations = cache[directory]
            else:
                prefix = f"{doc_tests.group(1).replace('-', '_')}::doctest"
                annotations = {}
            continue
        if prefix is None:
            continue

        result = RESULT.match(line)
        if result:
            output_of = None
            name, outcome = result.groups()
            entry = {
                "name": f"{prefix}::{name}",
                "outcome": OUTCOMES[outcome],
                "output": [],
                "categories": keys_of(annotations, name),
            }
            results.append(entry)
            by_name[name] = entry
            continue

        # After the results of a binary, the output of each failed test
        # follows under a heading that names it.
        heading = OUTPUT_OF.match(line)
        if heading:
            output_of = by_name.get(heading.group(1))
        elif line.startswith(("failures:", "test result:")):
            output_of = None
        elif output_of is not None:
            output_of["output"].append(line)
    return process.wait(), results


def write_trx(path, results, started, finished):
    def stamp(moment):
        return moment.isoformat(timespec="milliseconds")

    counts = {outcome: 0 for outcome in OUTCOMES.values()}
    for result in results:
        counts[result["outcome"]] += 1
        result["id"] = str(uuid.uuid5(ID_NAMESPACE, result["name"]))
        result["execution"] = str(uuid.uuid4())

    lines = [
        '<?xml version="1.0" encoding="utf-8"?>',
        f'<TestRun id="{uuid.uuid4()}" name={quoteattr("cargo test " + stamp(started))} xmlns="{NAMESPACE}">',
        f'  <Times creation="{stamp(started)}" queuing="{stamp(started)}" start="{stamp(started)}" finish="{stamp(finished)}" />',
        "  <Results>",
    ]
    for result in results:
        attributes = (
            f'executionId="{result["execution"]}" testId="{result["id"]}" '
            f'testName={quoteattr(result["name"])} computerName="" outcome="{result["outcome"]}" '
            f'testType="{UNIT_TEST_TYPE}" testListId="{RESULTS_NOT_IN_A_LIST}"'
        )
        if result["outcome"] != "Failed":
            lines.append(f"    <UnitTestResult {attributes} />")
            continue
        output = "".join(result["output"]).strip()
        # The line the panic message starts on, or the first line.
        message = next(
            (line for line in output.splitlines() if "panicked at" in line),
            output.splitlines()[0] if output else "the test failed",
        )
        lines += [
            f"    <UnitTestResult {attributes}>",
            "      <Output>",
            f"        <StdOut>{escape(output)}</StdOut>",
            "        <ErrorInfo>",
            f"          <Message>{escape(message)}</Message>",
            "        </ErrorInfo>",
            "      </Output>",
            "    </UnitTestResult>",
        ]
    lines += ["  </Results>", "  <TestDefinitions>"]
    for result in results:
        class_name, _, method = result["name"].rpartition("::")
        storage = quoteattr(result["name"].split("::", 1)[0])
        lines.append(f'    <UnitTest name={quoteattr(result["name"])} storage={storage} id="{result["id"]}">')
        if result["categories"]:
            lines.append("      <TestCategory>")
            lines += [
                f"        <TestCategoryItem TestCategory={quoteattr(key)} />"
                for key in result["categories"]
            ]
            lines.append("      </TestCategory>")
        lines += [
            f'      <Execution id="{result["execution"]}" />',
            f'      <TestMethod codeBase={storage} adapterTypeName="executor://cargo-test" '
            f"className={quoteattr(class_name)} name={quoteattr(method)} />",
            "    </UnitTest>",
        ]
    lines += ["  </TestDefinitions>", "  <TestEntries>"]
    lines += [
        f'    <TestEntry testId="{result["id"]}" executionId="{result["execution"]}" testListId="{RESULTS_NOT_IN_A_LIST}" />'
        for result in results
    ]
    executed = counts["Passed"] + counts["Failed"]
    lines += [
        "  </TestEntries>",
        "  <TestLists>",
        f'    <TestList name="Results Not in a List" id="{RESULTS_NOT_IN_A_LIST}" />',
        f'    <TestList name="All Loaded Results" id="{ALL_LOADED_RESULTS}" />',
        "  </TestLists>",
        f'  <ResultSummary outcome="{"Failed" if counts["Failed"] else "Completed"}">',
        f'    <Counters total="{len(results)}" executed="{executed}" passed="{counts["Passed"]}" '
        f'failed="{counts["Failed"]}" error="0" timeout="0" aborted="0" inconclusive="0" '
        f'passedButRunAborted="0" notRunnable="0" notExecuted="{counts["NotExecuted"]}" '
        'disconnected="0" warning="0" completed="0" inProgress="0" pending="0" />',
        "  </ResultSummary>",
        "</TestRun>",
    ]
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "w", encoding="utf-8") as trx:
        trx.write("\n".join(lines) + "\n")
    return counts


def main():
    if len(sys.argv) < 2 or sys.argv[1].startswith("-"):
        sys.exit("usage: ci/test-trx.py OUTPUT.trx [arguments of cargo test...]")
    output, arguments = sys.argv[1], sys.argv[2:]
    cargo_arguments, _ = split_arguments(arguments)

    binaries = test_binaries(cargo_arguments)
    started = datetime.now(timezone.utc)
    status, results = run_tests(arguments, binaries)
    finished = datetime.now(timezone.utc)
    counts = write_trx(output, results, started, finished)
    print(
        f"{output}: {len(results)} tests, {counts['Passed']} passed, "
        f"{counts['Failed']} failed, {counts['NotExecuted']} not run"
    )
    sys.exit(status)


if __name__ == "__main__":
    main()

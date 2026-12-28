#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Comment on the issues fixed by a PR with the first release of each release branch that has the fix."""

import argparse
import json
import re
import subprocess
import sys
import time

from datetime import date
from datetime import timedelta

REPO = "LadybirdBrowser/ladybird"
COMMENT_AUTHOR = {"__typename": "Bot", "login": "github-actions"}
IGNORE_MERGED_BEFORE = "2026-12-28T12:00:00Z"
RECHECK_PERIOD = timedelta(weeks=3)

QUERY = """
query($number: Int!) {
  repository(owner: "LadybirdBrowser", name: "ladybird") {
    issueOrPullRequest(number: $number) { ... on PullRequest {
      mergedAt baseRefName body mergeCommit { oid }
      labels(first: 100) { nodes { name } }
      timelineItems(last: 100, itemTypes: CROSS_REFERENCED_EVENT) {
        nodes { ... on CrossReferencedEvent { isCrossRepository source { ... on PullRequest {
          state mergedAt baseRefName body mergeCommit { oid }
        } } } }
      }
      closingIssuesReferences(first: 50) {
        nodes {
          number state repository { nameWithOwner }
          comments(last: 100) { nodes { databaseId body author { __typename login } } }
          timelineItems(last: 1, itemTypes: REOPENED_EVENT) { nodes { ... on ReopenedEvent { createdAt } } }
        }
      }
    } }
  }
}
"""


def run(*command):
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout


def version_key(version):
    return [int(part) for part in version.split(".")]


def refs(prefix, *arguments):
    names = run("git", "for-each-ref", "--format=%(refname)", *arguments, prefix).split()
    return sorted((name.removeprefix(prefix) for name in names), key=version_key)


def release_with(commit):
    if tags := refs("refs/tags/", "--contains", commit):
        return tags[0]
    if branches := refs("refs/remotes/origin/release/", "--contains", commit):
        patches = [version_key(tag)[2] for tag in refs("refs/tags/") if tag.startswith(f"{branches[0]}.")]
        return f"{branches[0]}.{max(patches, default=-1) + 1} (expected)"
    return None


def next_major_release():
    """Release branches are named after the ISO week in which they are created."""
    year, week = version_key(refs("refs/remotes/origin/release/")[-1])
    next_week = date.fromisocalendar(year, week, 1) + timedelta(weeks=1)
    year, week, _ = max(next_week, date.today()).isocalendar()
    return f"{year}.{week}.0 (expected)"


def backported_prs(body):
    """Return the PRs named in text such as "Backport of #1 and #2" or "the `release/2026.52` version of <PR URL>"."""
    body = body.replace(f"https://github.com/{REPO}/pull/", "#")
    lists = re.findall(r"\b(?:backport|version) of (#\d{1,9}\b(?:(?:, | and )#\d{1,9}\b)*)", body, re.IGNORECASE)
    return [int(number) for number in re.findall(r"\d+", " ".join(lists))]


def update_comments(number, dry_run, follow_backport=True):
    output = run("gh", "api", "graphql", "-F", f"number={number}", "-f", f"query={QUERY}")
    pr = json.loads(output)["data"]["repository"]["issueOrPullRequest"]
    if follow_backport and pr.get("baseRefName", "").startswith("release/"):
        # Anyone can open a PR, so limit the requests caused by its description.
        for original in backported_prs(pr["body"])[:10]:
            update_comments(original, dry_run, follow_backport=False)
    if not pr.get("mergedAt") or pr["baseRefName"] != "master":
        return

    sources = [item["source"] for item in pr["timelineItems"]["nodes"] if not item["isCrossRepository"]]
    backports = [
        source
        for source in sources
        if source.get("baseRefName", "").startswith("release/") and number in backported_prs(source["body"])
    ]
    merged_backports = [backport for backport in backports if backport["state"] == "MERGED"]
    if all(merged["mergedAt"] < IGNORE_MERGED_BEFORE for merged in [pr, *merged_backports]):
        return

    labels = {label["name"] for label in pr["labels"]["nodes"]}
    existing = {f"backport {backport['baseRefName'].removeprefix('release/')}" for backport in backports}
    missing = {label for label in labels if label.startswith("backport ")} - existing
    pending = any(backport["state"] == "OPEN" for backport in backports) or (missing and "no backport" not in labels)

    commits = [backport["mergeCommit"]["oid"] for backport in merged_backports]
    releases = {release for commit in commits if (release := release_with(commit))}
    releases.add(release_with(pr["mergeCommit"]["oid"]) or next_major_release())
    if pending and all("expected" in release for release in releases):
        return

    marker = f"<!-- fixed-by: {number} -->"
    lines = [f"- {release}" for release in sorted(releases, key=lambda release: version_key(release.split()[0]))]
    body = "\n".join([marker, f"The first Ladybird releases with the fix from #{number}:", "", *lines])

    for issue in pr["closingIssuesReferences"]["nodes"]:
        if issue["state"] != "CLOSED" or issue["repository"]["nameWithOwner"] != REPO:
            continue
        if any(event["createdAt"] > pr["mergedAt"] for event in issue["timelineItems"]["nodes"]):
            continue
        comments = reversed(issue["comments"]["nodes"])
        old = next((c for c in comments if c["author"] == COMMENT_AUTHOR and c["body"].startswith(marker)), None)
        if old and old["body"] == body:
            continue
        print(f"Issue #{issue['number']}:\n{body}\n")
        if dry_run:
            continue

        # Editing a comment notifies nobody, so an additional release gets a new comment.
        if old and old["body"].count("\n- ") >= len(lines):
            run("gh", "api", "-X", "PATCH", f"repos/{REPO}/issues/comments/{old['databaseId']}", "-f", f"body={body}")
        else:
            run("gh", "api", f"repos/{REPO}/issues/{issue['number']}/comments", "-f", f"body={body}")
            if old:
                run("gh", "api", "-X", "DELETE", f"repos/{REPO}/issues/comments/{old['databaseId']}")

        # GitHub asks for at least a second between requests that change something.
        time.sleep(1)


def merged_prs(search):
    arguments = ["--state", "merged", "--limit", "1000", "--search", search, "--json", "number,body,mergedAt"]
    return json.loads(run("gh", "pr", "list", "--repo", REPO, *arguments))


def prs_to_recheck():
    since = str(date.today() - RECHECK_PERIOD)
    backports = merged_prs(f"-base:master merged:>={since}")
    backported = {number for backport in backports for number in backported_prs(backport["body"])}
    fixes = merged_prs("base:master linked:issue")
    return [pr["number"] for pr in fixes if pr["mergedAt"] >= since or pr["number"] in backported]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dry-run", action="store_true", help="only print the comments")
    parser.add_argument("pr", type=int, nargs="*", help="PRs to check (default: all recently merged ones)")
    args = parser.parse_args()

    failed = []
    for number in args.pr or prs_to_recheck():
        try:
            update_comments(number, args.dry_run)
        except subprocess.CalledProcessError as error:
            print(f"#{number}: {error}", file=sys.stderr)
            failed.append(number)
    if failed:
        sys.exit(f"Failed for these PRs: {failed}")


if __name__ == "__main__":
    main()

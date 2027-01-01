import argparse
import html
import json
import os
import subprocess
from collections import defaultdict
from datetime import date, datetime, timedelta, timezone
from pathlib import Path

TITLE = "Supplied sources that failed two weeks in a row"
HERE = Path("target/catalogue-health")
GROUPS = {
    "again": "Repeated failures still open",
    "first": "First failure",
    "different": "Different coordinate system",
    "empty": "Empty sample, check the area",
    "refused": "Refuses this machine, check from a PC",
    "skipped": "Not checkable by us",
    "works": "Works",
}


def week(day):
    return day - timedelta(days=day.weekday())


def compare(rows, today, previous):
    last = {row["id"]: row for row in previous["rows"]} if previous else {}
    if not rows or len({row["id"] for row in rows}) != len(rows):
        raise ValueError("Missing or repeated source id")
    for row in rows:
        prior = last.get(row["id"], {})
        if row["status"] == "works":
            continue
        if row["status"] in ("failed", "different"):
            last_failure = prior.get("failed_on")
            consecutive = last_failure and week(date.fromisoformat(last_failure)) == week(today) - timedelta(weeks=1)
            row.update(since=prior.get("since", today.isoformat()), failed_on=today.isoformat(),
                       symptom=row["reason"], confirmed=bool(prior.get("confirmed") or consecutive))
        elif "since" in prior:
            for field in ("since", "failed_on", "symptom", "confirmed"):
                row[field] = prior[field]
    return {"date": today.isoformat(), "rows": rows}


def clean(text):
    return html.escape(" ".join(text.split())).replace("|", "\\|").replace("@", "@\u200b").replace("\x60", "&#96;")


def table_line(row):
    return f"| {clean(row['name'])} (`{clean(row['id'])}`) | {clean(row['reason'])} | {row.get('since', '')} |"


def table(rows):
    return "\n".join(["| Source | Result | Since |", "|---|---|---|", *map(table_line, rows)])


def report(checked):
    grouped = defaultdict(list)
    open_failures = []
    for row in checked["rows"]:
        status = row["status"]
        if row.get("confirmed"):
            open_failures.append(dict(row, reason=f"{row['symptom']} (last failed {row['failed_on']})"))
        if row.get("confirmed") and status in ("failed", "different"):
            key = "again"
        else:
            key = "first" if status == "failed" else status
        grouped[key].append(row)
    lines = [f"# Supplied sources · {checked['date']} · {len(checked['rows'])} entries"]
    for key, title in GROUPS.items():
        rows = grouped[key]
        if rows:
            lines.extend([f"## {title} ({len(rows)})", table(rows)])
    return "\n\n".join(lines) + "\n", open_failures


def gh(*args, body=None):
    return subprocess.run(["gh", *args], input=body, text=True, capture_output=True, check=True).stdout


def previous_run():
    runs = json.loads(gh("run", "list", "--workflow", "catalogue-health.yml", "--branch", "main",
                         "--limit", "50", "--json", "databaseId,event"))
    artifacts = json.loads(gh("api", "repos/{owner}/{repo}/actions/artifacts?name=kaartcatalogus-rapport&per_page=100"))
    saved = {item["workflow_run"]["id"] for item in artifacts["artifacts"] if not item["expired"]}
    for run in runs:
        number = str(run["databaseId"])
        if number == os.environ["GITHUB_RUN_ID"] or run["event"] not in ("schedule", "workflow_dispatch"):
            continue
        if run["databaseId"] in saved:
            folder = HERE / "previous"
            gh("run", "download", number, "-n", "kaartcatalogus-rapport", "-D", str(folder))
            history = folder / "history.json"
            return json.loads(history.read_text()) if history.exists() else None


def publish(rows, has_history):
    matches = json.loads(gh("issue", "list", "--state", "all", "--search", f'"{TITLE}" in:title',
                            "--json", "number,state,title,author"))
    issue = next((i for i in matches if i["title"] == TITLE and i["author"]["login"] in
                  ("app/github-actions", "github-actions[bot]")), None)
    if not rows:
        if has_history and issue and issue["state"] == "OPEN":
            gh("issue", "close", str(issue["number"]))
        return
    link = f"{os.environ['GITHUB_SERVER_URL']}/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{os.environ['GITHUB_RUN_ID']}"
    body = f"Please check these sources before offering them again. [All results]({link})\n\n"
    body += table([]) + "\n"
    for row in rows:
        line = table_line(row) + "\n"
        if len(body) + len(line) > 63000:
            body += "\nSee all results for the remaining sources."
            break
        body += line
    if issue:
        if issue["state"] == "CLOSED":
            gh("issue", "reopen", str(issue["number"]))
        gh("issue", "edit", str(issue["number"]), "--body-file", "-", body=body)
    else:
        gh("issue", "create", "--title", TITLE, "--body-file", "-", body=body)


def main():
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--compare", action="store_true")
    mode.add_argument("--publish", action="store_true")
    args = parser.parse_args()
    if (args.compare or args.publish) and (os.getenv("GITHUB_REF") != "refs/heads/main" or os.getenv("GITHUB_EVENT_NAME") not in {"schedule", "workflow_dispatch"}):
        parser.error("Publishing is only available to the weekly workflow on main")
    if args.publish:
        checked = json.loads((HERE / "history.json").read_text())
        publish(report(checked)[1], checked["has_history"])
        return
    today = datetime.now(timezone.utc).date()
    rows = json.loads((HERE / "rows.json").read_text())
    previous = previous_run() if args.compare else None
    checked = compare(rows, today, previous)
    checked["has_history"] = previous is not None
    text, _ = report(checked)
    (HERE / "history.json").write_text(json.dumps(checked))
    (HERE / "rapport.md").write_text(text)
    print(text)


if __name__ == "__main__":
    main()

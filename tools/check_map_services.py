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
    "again": "Failed two or more weeks in a row",
    "first": "First failure",
    "different": "Different fields or coordinate system",
    "empty": "Empty sample, check the area",
    "refused": "Refuses this machine, check from a PC",
    "skipped": "Not checkable by us",
    "works": "Works",
}


def week(day):
    return day - timedelta(days=day.weekday())


def compare(rows, today, previous):
    last = {}
    if previous and week(date.fromisoformat(previous["date"])) == week(today) - timedelta(weeks=1):
        last = {row["id"]: row for row in previous["rows"]}
    if not rows or len({row["id"] for row in rows}) != len(rows):
        raise ValueError("Missing or repeated source id")
    for row in rows:
        if row["status"] in ("failed", "different"):
            row["since"] = last.get(row["id"], {}).get("since", today.isoformat())
    return {"date": today.isoformat(), "rows": rows}


def clean(text):
    return html.escape(" ".join(text.split())).replace("|", "\\|").replace("@", "@\u200b").replace("\x60", "&#96;")


def table_line(row):
    return f"| {clean(row['name'])} (`{clean(row['id'])}`) | {clean(row['reason'])} | {row.get('since', '')} |"


def table(rows):
    return "\n".join(["| Source | Result | Since |", "|---|---|---|", *map(table_line, rows)])


def report(checked):
    grouped = defaultdict(list)
    for row in checked["rows"]:
        status = row["status"]
        if row.get("since", checked["date"]) < checked["date"]:
            key = "again"
        else:
            key = "first" if status == "failed" else status
        grouped[key].append(row)
    lines = [f"# Supplied sources · {checked['date']} · {len(checked['rows'])} entries"]
    for key, title in GROUPS.items():
        rows = grouped[key]
        if rows:
            lines.extend([f"## {title} ({len(rows)})", table(rows)])
    return "\n\n".join(lines) + "\n", grouped["again"]


def gh(*args, body=None):
    return subprocess.run(["gh", *args], input=body, text=True, capture_output=True, check=True).stdout


def previous_week(today):
    runs = json.loads(gh("run", "list", "--workflow", "catalogue-health.yml", "--branch", "main",
                         "--status", "success", "--limit", "50", "--json", "databaseId,createdAt"))
    for run in runs:
        if week(date.fromisoformat(run["createdAt"][:10])) == week(today) - timedelta(weeks=1):
            folder = HERE / "previous"
            gh("run", "download", str(run["databaseId"]), "-n", "kaartcatalogus-rapport", "-D", str(folder))
            history = folder / "history.json"
            if history.exists():
                return json.loads(history.read_text())
            break


def publish(rows):
    matches = json.loads(gh("issue", "list", "--state", "all", "--search", f'"{TITLE}" in:title',
                            "--json", "number,state,title,author"))
    issue = next((i for i in matches if i["title"] == TITLE and i["author"]["login"] in
                  ("app/github-actions", "github-actions[bot]")), None)
    if not rows:
        if issue and issue["state"] == "OPEN":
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
    parser.add_argument("--publish", action="store_true")
    args = parser.parse_args()
    if args.publish and (os.getenv("GITHUB_REF") != "refs/heads/main" or os.getenv("GITHUB_EVENT_NAME") not in {"schedule", "workflow_dispatch"}):
        parser.error("Publishing is only available to the weekly workflow on main")
    today = datetime.now(timezone.utc).date()
    rows = json.loads((HERE / "rows.json").read_text())
    checked = compare(rows, today, previous_week(today) if args.publish else None)
    text, repeated = report(checked)
    (HERE / "history.json").write_text(json.dumps(checked))
    (HERE / "rapport.md").write_text(text)
    print(text)
    if args.publish:
        publish(repeated)


if __name__ == "__main__":
    main()

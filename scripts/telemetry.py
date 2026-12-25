#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["typer>=0.12", "rich>=13"]
# ///
"""Summarises imetap's mode-error telemetry.

Reads imetap-telemetry.log (and the rotated .old file) and prints, per class of typing start and per
program, the number of typing starts, mode errors and the error rate, then a histogram of the
pause before the errors that came after a pause. On macOS it also counts the times the main thread
was stuck.

Usage: scripts/telemetry.py [--log PATH] [--top N]
"""

import os
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Annotated

import typer
from rich.console import Console
from rich.table import Table

console = Console()

PAUSE_CLASS = "after_pause_same_window"
# Upper bounds in seconds, with a label for each bucket.
PAUSE_BUCKETS = [
    (5, "3-5 s"),
    (10, "5-10 s"),
    (30, "10-30 s"),
    (60, "30-60 s"),
    (300, "1-5 min"),
    (float("inf"), "over 5 min"),
]


@dataclass
class Event:
    kind: str  # "typing_start", "error" or "stall"
    fields: dict[str, str]


def default_log() -> Path:
    """The log of the current user, where imetapd writes it."""
    if sys.platform == "win32":
        base = Path(os.environ["LOCALAPPDATA"])
    elif sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support"
    else:
        base = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local" / "share"))
    return base / "imetap" / "imetap-telemetry.log"


def parse(path: Path) -> list[Event]:
    """The events of a log, skipping lines it cannot read."""
    events = []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        words = line.split()
        if len(words) < 2:
            continue
        # Lines written before the rename say "onset".
        kind = "typing_start" if words[1] == "onset" else words[1]
        if kind not in ("typing_start", "error", "stall"):
            continue
        fields = dict(w.split("=", 1) for w in words[2:] if "=" in w)
        events.append(Event(kind, fields))
    return events


def rate_table(title: str, key: str, events: list[Event], top: int) -> Table:
    starts = Counter(e.fields.get(key, "-") for e in events if e.kind == "typing_start")
    errors = Counter(e.fields.get(key, "-") for e in events if e.kind == "error")
    table = Table(title=title)
    table.add_column(key)
    table.add_column("typing starts", justify="right")
    table.add_column("errors", justify="right")
    table.add_column("error rate", justify="right")
    names = sorted(starts.keys() | errors.keys(), key=lambda n: (-starts[n], n))
    for name in names[:top]:
        rate = f"{errors[name] / starts[name]:.1%}" if starts[name] else "-"
        table.add_row(name, str(starts[name]), str(errors[name]), rate)
    total_starts, total_errors = sum(starts.values()), sum(errors.values())
    total_rate = f"{total_errors / total_starts:.1%}" if total_starts else "-"
    table.add_section()
    table.add_row("all", str(total_starts), str(total_errors), total_rate)
    return table


def pause_histogram(events: list[Event]) -> Table:
    counts = Counter()
    for e in events:
        if e.kind != "error" or e.fields.get("class") != PAUSE_CLASS:
            continue
        secs = int(e.fields.get("gap_ms", "0")) / 1000
        label = next(label for bound, label in PAUSE_BUCKETS if secs < bound)
        counts[label] += 1
    table = Table(title="Pause before errors after a pause")
    table.add_column("pause")
    table.add_column("errors", justify="right")
    table.add_column("")
    widest = max(counts.values(), default=0)
    for _, label in PAUSE_BUCKETS:
        bar = "#" * round(30 * counts[label] / widest) if widest else ""
        table.add_row(label, str(counts[label]), bar)
    return table


def stall_table(events: list[Event]) -> Table:
    stalls = [e for e in events if e.kind == "stall"]
    table = Table(title="Main thread stalls (macOS)")
    table.add_column("during")
    table.add_column("stalls", justify="right")
    table.add_column("longest ms", justify="right")
    table.add_column("held keys", justify="right")
    for during in sorted({e.fields.get("during", "-") for e in stalls}):
        group = [e for e in stalls if e.fields.get("during", "-") == during]
        longest = max(int(e.fields.get("busy_ms", "0")) for e in group)
        held = sum(int(e.fields.get("held", "0")) for e in group)
        table.add_row(during, str(len(group)), str(longest), str(held))
    return table


def main(
    log: Annotated[
        Path | None, typer.Option(help="The log to read. Defaults to the one imetapd writes.")
    ] = None,
    top: Annotated[int, typer.Option(help="Show at most this many programs.")] = 20,
) -> None:
    path = log or default_log()
    files = [p for p in (path.with_name(path.name + ".old"), path) if p.exists()]
    if not files:
        console.print(f"[red]no telemetry log at {path}[/red] (turn it on: imetap config set telemetry.enabled true)")
        raise typer.Exit(1)
    events = [e for p in files for e in parse(p)]
    console.print(f"read {', '.join(str(p) for p in files)}")
    console.print(rate_table("By class", "class", events, top=len(events) or 1))
    console.print(rate_table("By program", "exe", events, top=top))
    console.print(pause_histogram(events))
    console.print(stall_table(events))


if __name__ == "__main__":
    typer.run(main)

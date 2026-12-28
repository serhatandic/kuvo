"""Split a Mac round between two test slots, longest observed scenarios first."""
import re
import statistics
import sys
from pathlib import Path


def duration(log):
    # Read just the TAP footer. Incomplete or entirely skipped runs tell us
    # nothing about the next run. Queue time isn't part of TAP duration.
    try:
        with log.open("rb") as f:
            f.seek(max(0, f.seek(0, 2) - 512))
            footer = f.read()
    except OSError:
        return None
    match = re.search(rb"^# duration_ms (\d+(?:\.\d+)?)\s*$", footer, re.M)
    if match and re.search(rb"^# pass [1-9]", footer, re.M):
        return float(match[1])
    return None


def split(folder, current, names):
    # Only earlier local rounds. Keep the lookback and reads bounded, even
    # for a new scenario. Three samples keep one bad run from deciding.
    prior = []
    for path in folder.glob("after-*"):
        match = re.fullmatch(r"after-(\d+)[a-z]?", path.name)
        if match and int(match[1]) < current:
            prior.append((int(match[1]), path))
    rounds = sorted(prior, reverse=True)[:64]
    costs = {}
    for name in names:
        samples = []
        for _, path in rounds:
            value = duration(path / (name + ".tap"))
            if value is not None:
                samples.append(value)
                if len(samples) == 3:
                    break
        if samples:
            costs[name] = statistics.median(samples)
    typical = statistics.median(costs.values()) if costs else 1
    streams = [[], []]
    elapsed = [0, 0]
    for name in sorted(names, key=lambda n: costs.get(n, typical), reverse=True):
        i = 0 if elapsed[0] <= elapsed[1] else 1
        streams[i].append(name)
        elapsed[i] += costs.get(name, typical)
    return streams


if __name__ == "__main__":
    current = int(re.fullmatch(r"(\d+)[a-z]?", sys.argv[2])[1])
    print("|".join(" ".join(s) for s in split(Path(sys.argv[1]), current, sys.argv[3:])))

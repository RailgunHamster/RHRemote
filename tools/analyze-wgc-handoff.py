"""Separate host-side WGC call intervals for delivered monitor textures.

All times refer to the host steady clock. No inference about GPU execution or
the contents of unobserved frames. The optional motion CSV is host-side too.
"""
import argparse
import csv
import json
import math
from pathlib import Path

STAMPS = ("dequeued_us", "writable_us", "posted_us", "received_us",
          "readable_us", "pooled_us", "copied_us")
STEPS = ("present_to_dequeue", "dequeue_to_write_lock", "submit_and_close",
         "post_to_receive", "receive_to_read_lock", "read_lock_to_pool",
         "pool_to_copy_return", "copy_to_ready")


def intervals(row):
    handoff = row.get("wgc_handoff")
    if handoff is None:
        return None
    if not isinstance(handoff, dict) or row.get("event") != "capture_ready":
        raise ValueError("Not a capture handoff")
    stamps = [handoff.get(k) for k in STAMPS] + [row.get("capture_ready_us")]
    seq, retries = handoff.get("sequence"), handoff.get("read_retries")
    if (any(type(n) is not int or n <= 0 for n in stamps + [seq, row.get("source")])
            or type(retries) is not int or retries < 0 or stamps != sorted(stamps)):
        raise ValueError("Invalid monitor handoff or clock ordering")
    present = row.get("source_present_us")
    if row.get("source_time_known") is not True or type(present) is not int or not 0 < present <= stamps[0]:
        # A missing or inconsistent presentation time cannot invalidate measured
        # worker-to-parent intervals. Never convert the unknown time to zero.
        present = None
    return {name: b - a if a is not None else None
            for name, a, b in zip(STEPS, [present] + stamps, stamps)}


def stats(values):
    ordered = sorted(v for v in values if v is not None)
    n = len(ordered)
    if not n:
        return {"n": 0}
    return {"n": n, "p50": ordered[(n-1)//2], "p95": ordered[math.ceil(.95*n)-1],
            "max": ordered[-1], "over_200ms": sum(v > 200_000 for v in ordered)}


def summarize(captures):
    records = []
    unsupported = 0
    seen = set()
    for row in captures:
        delta = intervals(row)
        if delta is None:
            unsupported += 1
            continue
        if row["source"] in seen:
            raise ValueError("Duplicate capture identity")
        seen.add(row["source"])
        records.append((row, delta))
    details = []
    gap_count = 0
    for row, delta in sorted(records, key=lambda e: e[0]["capture_ready_us"]):
        handoff = row["wgc_handoff"]
        age = sum(delta.values()) if delta[STEPS[0]] is not None else None
        measured = sum(v for v in delta.values() if v is not None)
        if measured <= 100_000:
            continue
        details.append(dict(source=row["source"], sequence=handoff["sequence"],
                            ready_us=row["capture_ready_us"], age_us=age,
                            retries=handoff["read_retries"], intervals_us=delta))
        gap_count += measured > 200_000
    return dict(captures=len(captures), measured=len(records), unprofiled=unsupported,
                unknown_present=sum(d[STEPS[0]] is None for _, d in records),
                retried_frames=sum(r["wgc_handoff"]["read_retries"] > 0 for r, _ in records),
                spans_us={k: stats(d[k] for _, d in records) for k in STEPS},
                measured_over_200ms=gap_count, measured_over_100ms=details)


def analyze(path, motion=None):
    with path.open(encoding="utf-8-sig") as f:
        header = json.loads(next(f))
        if header.get("event") != "trace_begin" or not header.get("trace_id"):
            raise ValueError("Host trace header missing")
        frames, closed = [], False
        for line in f:
            row = json.loads(line)
            if closed or row.get("event") == "trace_begin":
                raise ValueError("Multiple or trailing traces")
            if row.get("event") == "trace_end":
                if (row.get("lost_events") != 0 or row.get("size_limit_reached") is not False
                        or row.get("write_failed") is not False):
                    raise ValueError("Incomplete trace")
                closed = True
            if row.get("event") == "capture_ready":
                if row.get("trace_id") != header["trace_id"]:
                    raise ValueError("Different tracing sessions")
                frames.append(row)
        if not closed:
            raise ValueError("Missing trace footer")
    if not motion:
        return {"all": summarize(frames)}
    with motion.open(encoding="utf-8-sig") as f:
        rows = list(csv.reader(f))
    if rows[0][0] != "begin" or rows[-1][0] != "end":
        raise ValueError("Missing motion boundary")
    offset = header["unix_origin_us"] - header["steady_origin_us"]
    start, end = int(rows[0][1]) - offset, int(rows[-1][1]) - offset
    if not 29_950_000 <= end-start < 32_000_000:
        raise ValueError("Expected a 30 second host motion trace")
    phases = (("scroll", start + 1_800_000, start + 15_000_000),
              ("move", start + 15_000_000, end - 2_000_000))
    return {name: summarize([r for r in frames if a <= r["capture_ready_us"] < b])
            for name, a, b in phases}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("--motion", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    result = analyze(args.host, args.motion)
    data = json.dumps(result, indent=2) + "\n"
    if args.output:
        args.output.write_text(data, encoding="utf-8")
    else:
        print(data, end="")
    if any(not phase["measured"] for phase in result.values()):
        raise SystemExit(2)

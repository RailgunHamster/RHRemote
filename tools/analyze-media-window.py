"""Compare one measured video window by frame identity, using separate host/client clocks.

This never repairs a whole-trace anomaly or estimates absolute network latency.
The scope is explicit: client assembled frame numbers in the recorded interval,
and the unambiguous host submissions spanning those numbers in the same session.
"""
import argparse
import collections
import csv
import importlib.util
import json
import math
from pathlib import Path


def module(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


host = module("media_host", "analyze-host-frames.py")
client = module("media_client", "analyze-statistics.py")


def cadence(stamps):
    # Separate frames can share a microsecond; do not silently drop either one.
    stamps = sorted(stamps)
    gaps = [(b - a) / 1000 for a, b in zip(stamps, stamps[1:])]
    return {"count": len(stamps), "fps": (len(stamps) - 1) * 1e6 / (stamps[-1] - stamps[0])
            if len(stamps) > 1 and stamps[-1] > stamps[0] else None,
            "gap_ms": host.distribution(gaps), "over_50ms": sum(v > 50 for v in gaps),
            "over_100ms": sum(v > 100 for v in gaps)}


def source_progress(frames, by_frame, received, lo, hi):
    """Measure progress at render return. Source IDs identify captures, not pixel differences."""
    seen = set()
    changes = []
    unknown = 0
    rendered = []
    for frame in frames:
        n = frame["frame"]
        if n not in received or "encode_begin_us" not in frame:
            continue
        stamp = by_frame[n]["events"].get("render_return")
        if stamp is not None and lo <= stamp <= hi:
            rendered.append((stamp, n, frame))
    for stamp, _, frame in sorted(rendered, key=lambda item: item[:2]):
        if not frame.get("metadata_known"):
            unknown += 1
            continue
        source_id = frame.get("source")
        # A repeat can be the first copy to reach the renderer after packet loss.
        # Zero is the encoder's priming frame. Never count it as a capture.
        if source_id and source_id not in seen:
            changes.append(stamp)
            seen.add(source_id)
    boundaries = [lo, *changes, hi]
    gaps = [(b - a) / 1000 for a, b in zip(boundaries, boundaries[1:])]
    return {"render_returns": len(rendered), "unknown_metadata": unknown,
            "distinct_capture_ids": len(changes), "captures_per_s": len(changes) * 1e6 / (hi - lo),
            "longest_gap_ms": max(gaps), "gaps_over_200ms": sum(gap > 200 for gap in gaps),
            "gaps_at_least_1s": sum(gap >= 1000 for gap in gaps),
            "scope": "First render return for each observed capture ID, with both window edges. Static content can legitimately have long gaps."}


def motion_check(result, limit_ms):
    """Optional bound for a controlled continuous motion load, independent of file completeness."""
    if not math.isfinite(limit_ms) or limit_ms <= 0:
        raise ValueError("Expected a positive finite source gap limit")
    progress = result["client_source_progress"]
    valid = result["window_host_complete"] and not progress["unknown_metadata"]
    passed = bool(valid and progress["distinct_capture_ids"] >= 2 and progress["longest_gap_ms"] <= limit_ms)
    return {"limit_ms": limit_ms, "passed": passed, "valid_metadata": valid}


def slowest_second(stamps, left, right):
    """Fewest first renders in any complete [t, t + 1s) on the client clock.

    The count can drop only just after a render leaves the interval. Check
    those integer microseconds and the leading edge, including a silent tail.
    The input is sorted, already de-duplicated by capture ID, and in phase.
    """
    second = 1_000_000
    if right - left < second:
        return None
    start = left
    first = end = 0
    fewest = len(stamps) + 1
    while start + second <= right:
        while first < len(stamps) and stamps[first] < start:
            first += 1
        while end < len(stamps) and stamps[end] < start + second:
            end += 1
        count = end - first
        if count < fewest:
            fewest, offset = count, start - left
        if not count:
            break
        start = stamps[first] + 1
    return {"distinct_sources": fewest, "phase_offset_us": offset}


def desktop_motion(case, result, events, host_rows, min_fps, max_gap_ms):
    """Check a two-phase scroll/drag run entirely on the client clock."""
    if not math.isfinite(min_fps) or min_fps <= 0:
        raise ValueError("Expected a positive finite minimum source rate")
    overall = motion_check(result, max_gap_ms)
    lo, hi = case["measurementStartUs"], case["measurementEndUs"]
    start, split, stop = case["motionStartUs"], case["motionSplitUs"], case["motionEndUs"]
    if not (start <= lo < split < hi <= stop):
        raise ValueError("Desktop motion phases must span the measurement interval")
    # Reject an encoder restart even if the new process resets its source IDs.
    sends = [r for r in host_rows if r["event"] == "send_end"]
    # A replacement encoder can start converting a frame and be torn down
    # before its first packet. Count the whole trace, not only delivered packets.
    # capture_ready belongs to the producer and uses a reservation of zero.
    pipeline = {"convert_begin", "convert_end", "encode_begin", "encode_end",
                "encode_output", "input_abandoned", "send_begin", "send_end"}
    generations = {r.get("generation") for r in host_rows if r["event"] in pipeline}
    transmitted = {r["generation"] for r in sends}
    sent = {r["frame"]: r for r in sends}
    valid = (overall["valid_metadata"] and bool(transmitted)
             and all(type(g) is int and g > 0 for g in generations) and len(sent) == len(sends)
             and not result["host_frame_numbers_absent_from_client_window"])
    seen = set()
    changes = []
    for r in sorted((ev for ev in events if ev["event"] == "render_return"), key=lambda ev: ev["ts_us"]):
        t = r["ts_us"]
        if t >= hi:
            break
        frame = sent.get(r["frame"])
        if not frame or not frame.get("metadata_known"):
            if t >= lo:
                valid = False
            continue
        source = frame.get("source")
        if type(source) is not int or source < 0:
            if t >= lo:
                valid = False
            continue
        if source and source not in seen:
            seen.add(source)
            if t >= lo:
                changes.append(t)
    phases, gap = phase_progress(changes, lo, split, hi, min_fps, max_gap_ms)
    return {"passed": valid and len(generations) == 1 and gap <= max_gap_ms and all(p["passed"] for p in phases.values()),
            "valid_metadata": valid, "encoder_generations": len(generations), "phases": phases,
            "transmitting_generations": len(transmitted),
            "longest_gap_ms": gap, "min_fps": min_fps, "max_gap_ms": max_gap_ms}


def phase_progress(changes, lo, split, hi, min_fps, max_gap_ms):
    """Score a sorted list on one clock, including both ends and the phase transition."""
    phases = {}
    for name, left, right in (("scroll", lo, split), ("move", split, hi)):
        stamps = [t for t in changes if left <= t < right]
        edges = [left, *stamps, right]
        gap = max(b - a for a, b in zip(edges, edges[1:])) / 1000
        rate = len(stamps) * 1e6 / (right - left)
        slowest = slowest_second(stamps, left, right)
        phases[name] = {"fps": rate, "longest_gap_ms": gap, "distinct_sources": len(stamps),
                        "slowest_second": slowest,
                        "passed": (len(stamps) >= 2 and rate >= min_fps and gap <= max_gap_ms
                                   and slowest is not None and slowest["distinct_sources"] >= min_fps)}
    # Also check the transition, since splitting a freeze could hide it.
    edges = [lo, *changes, hi]
    gap = max(b - a for a, b in zip(edges, edges[1:])) / 1000
    return phases, gap


def scene_bounds(lines, case, header):
    """Read the 60 Hz test window's action log. Its UTC timestamps belong to the producer."""
    if len(lines) < 4 or len(lines[0]) != 6 or lines[0][0] != "begin" or lines[-1][:1] != ["end"] or len(lines[-1]) != 2:
        raise ValueError("Missing motion scene start or end")
    if case.get("motionMark", {}).get("head") != ",".join(lines[0]):
        raise ValueError("Motion marker belongs to another run")
    start, width, height, window_width, window_height = map(int, lines[0][1:])
    end = int(lines[-1][1])
    span = case["motionEndUs"] - case["motionStartUs"]
    if (span < 2_000_000 or span % 1_000_000 or abs(end - start - span) > 200_000
            or case["motionSplitUs"] - case["motionStartUs"] != span // 2):
        raise ValueError("Incomplete or inconsistent scene duration")
    if case["verifiedDimensions"] != f"{width}x{height}" or (window_width, window_height) != (960, 540):
        raise ValueError("Unexpected scene geometry")
    previous, last = -1, start
    actions = []
    for row in lines[1:-1]:
        tick, issued, ready, finished = map(int, row)
        if not (previous < tick and last <= issued <= ready <= finished <= end):
            raise ValueError("Invalid motion action order")
        previous, last = tick, finished
        actions.append((tick, issued))
    # Measure the transition at the first actual move, not when a marker file
    # reached the client. Keep skipped ticks and long calls inside the interval.
    split = next((issued for tick, issued in actions if tick * 1_000_000 >= span * 30), None)
    if split is None or split - start < 1_000_000 or end - split < 1_000_000:
        raise ValueError("Missing scroll or drag interval")
    origin = header["steady_origin_us"] - header["unix_origin_us"]
    return (start + origin, split + origin, end + origin), [issued + origin for _, issued in actions]


def full_scene(case, lines, events, rows, min_fps, max_gap_ms, parse_issues=None):
    """Verify the untrimmed actions and rendered sources without subtracting different PCs' clocks."""
    (lo, split, hi), actions = scene_bounds(lines, case, rows[0])
    rendered = {}
    for event in events:
        if event["event"] == "render_return":
            n = event["frame"]
            rendered[n] = min(rendered.get(n, event["ts_us"]), event["ts_us"])
    sends = [r for r in rows if r["event"] == "send_end" and r["frame"] in rendered]
    # Bracket the complete motion by matching real wire frame numbers. A late
    # startup notification or an early recording stop must never shorten it.
    before = max((r for r in sends if r["at_us"] <= lo), key=lambda r: r["at_us"], default=None)
    middle = min((r for r in sends if r["at_us"] >= split), key=lambda r: r["at_us"], default=None)
    after = min((r for r in sends if r["at_us"] >= hi), key=lambda r: r["at_us"], default=None)
    if not before or not middle or not after:
        raise ValueError("Rendered frames do not bracket the entire host scene")
    left, transition, right = (rendered[r["frame"]] for r in (before, middle, after))
    if not left < transition < right:
        raise ValueError("Ambiguous client render boundaries")
    bounds = dict(case, measurementStartUs=left, measurementEndUs=right, motionStartUs=left,
                  motionSplitUs=transition, motionEndUs=right)
    measured = analyze(bounds, events, rows, parse_issues)
    client_progress = desktop_motion(bounds, measured, events, rows, min_fps, max_gap_ms)
    # Count each producer callback only if a copy reached render return. A
    # priming frame never qualifies, and re-encoding cannot generate a source.
    delivered = {r["source"] for r in sends if r.get("metadata_known") and r.get("source")
                 and left <= rendered[r["frame"]] <= right}
    captures = {r["source"]: r["capture_ready_us"] for r in rows
                if r["event"] == "capture_ready" and r["source"] in delivered}
    timings = sorted(t for t in captures.values() if lo <= t < hi)
    source_phases, source_gap = phase_progress(timings, lo, split, hi, min_fps, max_gap_ms)
    action_phases, action_gap = phase_progress(actions, lo, split, hi, min_fps, max_gap_ms)
    passed = (measured["whole_host_trace_complete"] and client_progress["passed"]
              and source_gap <= max_gap_ms and action_gap <= max_gap_ms
              and all(p["passed"] for phases in (source_phases, action_phases) for p in phases.values()))
    return {"passed": passed, "producer_duration_us": hi - lo, "client_duration_us": right - left,
            "source_phases": source_phases, "source_gap_ms": source_gap, "client": client_progress,
            "action_phases": action_phases, "action_gap_ms": action_gap,
            "whole_host_trace_complete": measured["whole_host_trace_complete"]}


def analyze(case, events, host_rows, parse_issues=None):
    lo, hi = case["measurementStartUs"], case["measurementEndUs"]
    if any(type(v) not in (int, float) or not math.isfinite(v) for v in (lo, hi)) or hi <= lo:
        raise ValueError("Invalid client measurement interval")
    global_host, _, _, _ = host.analyze(host_rows, parse_issues)
    direct_receive=client.direct_frame_clock(events)
    # Frame-local startup/shutdown defects may be outside this named window.
    # File integrity and identity defects cannot be hidden by selecting a subset.
    integrity_names = {"mixed_trace_identity", "invalid_event_fields", "unknown_event",
                       "missing_frame_identity", "missing_packet_identity", "unexpected_packet_identity",
                       "missing_footer", "duplicate_footer", "events_after_footer", "invalid_footer",
                       "footer_precedes_events", "recorder_lost_events", "recorder_size_limit",
                       "recorder_write_failed", "conflicting_capture_identity", "missing_capture_identity",
                       "packet_reused_across_frames", *(parse_issues or {})}
    integrity_names.add("invalid_capture_work")
    integrity_names.update(("invalid_encoder_work", "encoder_work_overflow"))
    integrity = {k: v for k, v in global_host["issues"].items() if k in integrity_names}
    if any(k in integrity for k in ("mixed_trace_identity", "invalid_event_fields", "unknown_event",
                                   "missing_frame_identity", "missing_packet_identity", "unexpected_packet_identity")):
        raise ValueError("Host event identity/schema is invalid: " + json.dumps(integrity, sort_keys=True))
    by_frame = {}
    for row in events:
        if row.get("frame", -1) >= 1:
            frame = by_frame.setdefault(int(row["frame"]), {"events": {}, "fields": {}})
            frame["events"].setdefault(row["event"], row["ts_us"])
            if row["event"] == "frame_assembled":
                frame["fields"] = row.get("fields", {})
    received = {n for n, f in by_frame.items() if lo <= f["events"].get("frame_assembled", float("inf")) <= hi}
    if not received:
        raise ValueError("No assembled client frames in the requested window")
    first, last = min(received), max(received)
    submissions = collections.defaultdict(set)
    for row in host_rows:
        if row.get("event") == "encode_begin" and first <= row["frame"] <= last:
            submissions[row["frame"]].add(row["generation"])
    ambiguous = [n for n, generations in submissions.items() if len(generations) != 1]
    missing = sorted(received - set(submissions))
    if ambiguous or missing:
        raise ValueError("Frame identity cannot be aligned unambiguously: ambiguous=" + str(ambiguous[:20]) + "; unmatched=" + str(missing[:20]))
    keys = {(next(iter(generations)), n) for n, generations in submissions.items()}
    selected = [r for r in host_rows if (r.get("generation"), r.get("frame")) in keys]
    sources = {r["source"] for r in selected if r.get("source")}
    captures = [r for r in host_rows if r.get("event") == "capture_ready" and r["source"] in sources]
    # Retain the original header/footer and loss flags. This is a named subset,
    # never a replacement raw file and never a claim that its whole file is fixed.
    subset = [host_rows[0], *captures, *selected, *[r for r in host_rows if r.get("event") == "trace_end"]]
    scoped, frames, packets, _ = host.analyze(subset, parse_issues)
    seconds = (hi - lo) / 1e6
    packet_sets = collections.defaultdict(list)
    for packet in packets:
        packet_sets[(packet["generation"], packet["frame"])].append(packet)
    client_cadence = {}
    for name in ("packet_first", "frame_assembled", "decode_output", "render_submit", "render_return", "surface_render_callback"):
        client_cadence[name] = cadence(f["events"][name] for f in by_frame.values()
                                         if name in f["events"] and lo <= f["events"][name] <= hi)
    metrics = {}
    for name, (begin, end) in client.PAIRS.items():
        values = [(f["events"][end] - f["events"][begin]) / 1000 for n, f in by_frame.items()
                  if n in received and begin in f["events"] and end in f["events"] and f["events"][end] >= f["events"][begin]]
        metrics[name] = host.distribution(values)
    start_host = min(r["at_us"] for r in selected if r["event"] == "encode_begin")
    end_host = max((r["at_us"] for r in selected if r["event"] == "send_end"), default=start_host)
    captures_inside = [r for r in host_rows if r.get("event") == "capture_ready" and start_host <= r["at_us"] <= end_host]
    sender_cadence = {}
    for key, field in (("output", "output_us"), ("send_begin", "send_begin_us"), ("send_return", "send_end_us")):
        boundary = max if key == "send_return" else min
        sender_cadence[key] = cadence(boundary(p[field] for p in group if field in p) for group in packet_sets.values() if any(field in p for p in group))
    drops = collections.Counter(r.get("fields", {}).get("reason", "unknown") for r in events
                                if r.get("event") == "frame_drop" and lo <= r["ts_us"] <= hi)
    host_encoded = sum(p.get("encoded_bytes", 0) for p in packets)
    host_payload = sum(p.get("udp_payload_bytes", 0) for p in packets)
    source_before, source_after = case.get("sourceBefore", {}), case.get("sourceAfter", {})
    source_seconds = source_after.get("elapsed_s", 0) - source_before.get("elapsed_s", 0)
    source = {"physical_paint_measured": False, "file_fps": source_before.get("source_file_fps"),
              "client_window_seconds": seconds, "controller_healthy_at_endpoints": None,
              "scope_covers_client_window": None}
    if source_before and source_after:
        source["controller_healthy_at_endpoints"] = all(
            endpoint.get("phase") == "playing" and endpoint.get("ended") is False and not endpoint.get("error")
            for endpoint in (source_before, source_after))
    if source_seconds > 0:
        source["scope_covers_client_window"] = source_seconds >= seconds
    if source_seconds > 0 and source_before.get("media_time_s") is not None and source_after.get("media_time_s") is not None:
        source.update(reading_interval_s=source_seconds,
                      playback_clock_rate=(source_after["media_time_s"] - source_before["media_time_s"]) / source_seconds,
                      player_dropped_frames_delta=source_after["player_dropped_frames"] - source_before["player_dropped_frames"])
    # File completeness is independent of whether the source was a valid load.
    # Recompute this from the observations, never trust a caller's PASS/eligible flag.
    source["comparison_eligible"] = None
    if (source.get("reading_interval_s", 0) > 0 and type(source.get("file_fps")) in (int, float) and
            source["file_fps"] > 0 and "player_dropped_frames_delta" in source):
        dropped = source["player_dropped_frames_delta"]
        fraction = dropped / (source["reading_interval_s"] * source["file_fps"])
        source["player_dropped_fraction"] = fraction
        source["comparison_eligible"] = (source["controller_healthy_at_endpoints"] is True and
                                         source["scope_covers_client_window"] is True and
                                         .98 <= source["playback_clock_rate"] <= 1.02 and
                                         dropped >= 0 and fraction <= .01)
    source["comparison_criteria"] = "Playing controller endpoints, actual source scope covering the full client window, playback clock within2% of real time and player drops<=1%; neither proves unique pictures or physical paint"
    return {"schema": "rhremote.media-window/v1", "client_id": global_host["client_id"], "trace_id": global_host["trace_id"],
            "scope": {"client_start_us": lo, "client_end_us": hi, "seconds": seconds, "first_frame": first, "last_frame": last,
                      "selection": "Client assembly timestamps select ordinal boundaries; host submissions use that inclusive frame-number range in the same trace. Source captures for metrics are referenced inputs.",
                      "host_clock_not_subtracted_from_client": True},
            "whole_host_trace_complete": global_host["complete"], "whole_host_trace_issues": global_host["issues"],
            "window_host_complete": scoped["complete"] and not integrity, "window_host_issues": scoped["issues"],
            "whole_file_integrity_issues": integrity,
            "host_submissions": scoped["frame_count"], "host_packets": scoped["packet_count"], "client_assembled_frames": len(received),
            "host_frame_numbers_absent_from_client_window": sorted(set(submissions) - received),
            "host_metrics_ms": scoped["metrics_ms"], "host_sender_cadence": sender_cadence,
            "host_capture_callbacks_inside_send_span": cadence(r["at_us"] for r in captures_inside),
            "host_fresh_submissions": scoped["fresh_submissions"], "host_repeat_submissions": scoped["repeat_or_priming_submissions"],
            "client_source_progress": source_progress(frames, by_frame, received, lo, hi),
            "client_cadence": client_cadence, "client_metrics_ms": metrics, "client_frame_drops": dict(drops),
            "host_encoded_mbps": host_encoded * 8 / seconds / 1e6, "host_udp_payload_mbps": host_payload * 8 / seconds / 1e6,
            "udp_payload_to_encoded_ratio": host_payload / host_encoded if host_encoded else None,
            "client_encoded_payload_mbps": sum(by_frame[n]["fields"].get("bytes", 0) for n in received) * 8 / seconds / 1e6,
            "source": source, "measurement": {"absolute_network_latency_measured": False, "physical_scanout_measured": False,
            "unique_picture_fps_measured": False, "send_endpoint": "send_call_return",
            "receive_assembly_high_resolution_proven": direct_receive,
            "receive_assembly_timing": "Direct recorder-domain microsecond timestamps at UDP receive return and decode-unit readiness. These are software call boundaries, not NIC receipt or scanout." if direct_receive else "Legacy native packet_first/frame_assembled timestamps are millisecond-clock backprojections, or the direct clock contract is incomplete. Reassembly and pre-decoder queue metrics retain those estimates; they are not exact receipt or waiting spans. Direct decode/render call events and host capture work are separate measurements.",
            "byte_rates": "Both payload rates use the client interval and aligned ordinal range, not link throughput. UDP payload includes FEC and packetization; no IP/TCP/TLS/iroh wire overhead is counted.",
            "missing_frames": "An absent frame number alone does not locate loss or prove a particular network queue.",
            "scope": "A complete selected window does not make a whole trace complete; unselected startup/shutdown anomalies remain reported."}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", type=Path)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--desktop-scene", type=Path,
                        help="Also require the complete host motion CSV and matching rendered frame boundaries.")
    parser.add_argument("--max-source-gap-ms", type=float,
                        help="For continuous motion only. Fail if rendered capture IDs stall beyond this limit or evidence is insufficient.")
    parser.add_argument("--min-desktop-fps", type=float,
                        help="Require both the phase average and every full rolling second to meet the minimum. "
                             "Each phase needs at least one second, motionStartUs, motionSplitUs, motionEndUs and --max-source-gap-ms.")
    args = parser.parse_args()
    if args.desktop_scene and args.min_desktop_fps is None:
        parser.error("--desktop-scene requires --min-desktop-fps and --max-source-gap-ms")
    if args.min_desktop_fps is not None and args.max_source_gap_ms is None:
        parser.error("--min-desktop-fps requires --max-source-gap-ms")
    case = json.loads(args.case.read_text(encoding="utf-8-sig"))
    if case["result"] != "PASS":
        raise ValueError("Media capture failed; it cannot be presented as a completed window")
    root = Path(case["trace"])
    manifest = json.loads((root / "manifest.json").read_text(encoding="utf-8-sig"))
    if manifest.get("schema") != "rhremote.statistics/v1":
        raise ValueError("Invalid client run")
    events, health = [], []
    if not manifest.get("files"):
        raise ValueError("Client run has no recorder files")
    for name in manifest["files"]:
        if Path(name).name != name or not name.endswith(".jsonl"):
            raise ValueError("Invalid client file name")
        path = root / name
        host.no_symlink(path.absolute())
        rows, state = client.read_client_file(path)
        events += rows
        health.append(state)
    if client.input_file_warnings(health):
        raise ValueError("Client recorder is incomplete; retain original data")
    host.no_symlink(args.host.absolute())
    rows, parse_issues, identity = host.load(args.host)
    if not rows or rows[0].get("client_id") != root.name:
        raise ValueError("Host file belongs to another client run")
    result = analyze(case, events, rows, parse_issues)
    if args.max_source_gap_ms is not None:
        result["motion_check"] = motion_check(result, args.max_source_gap_ms)
        if args.min_desktop_fps is not None:
            result["desktop_motion"] = desktop_motion(case, result, events, rows, args.min_desktop_fps, args.max_source_gap_ms)
            if args.desktop_scene:
                host.no_symlink(args.desktop_scene.absolute())
                with args.desktop_scene.open(encoding="utf-8-sig", newline="") as stream:
                    result["full_scene"] = full_scene(case, list(csv.reader(stream)), events, rows,
                                                     args.min_desktop_fps, args.max_source_gap_ms, parse_issues)
    result["host_input"] = identity
    result["case_file"] = str(args.case.resolve())
    destination = args.output or args.case.with_suffix(".window.json")
    host.atomic_write(destination, lambda stream: json.dump(result, stream, ensure_ascii=False, indent=2))
    print(json.dumps({"output": str(destination), "window_host_complete": result["window_host_complete"],
                      "whole_host_trace_complete": result["whole_host_trace_complete"],
                      "source_comparison_eligible": result["source"]["comparison_eligible"],
                      "client_render": result["client_cadence"]["render_return"],
                      "client_source_progress": result["client_source_progress"],
                      "motion_check": result.get("motion_check"),
                      "full_scene": result.get("full_scene"),
                      "host_send": result["host_sender_cadence"]["send_return"],
                      "host_udp_payload_mbps": result["host_udp_payload_mbps"]}, indent=2))
    if any(not result[key]["passed"] for key in ("motion_check", "desktop_motion", "full_scene") if key in result):
        raise SystemExit(2)


if __name__ == "__main__":
    main()

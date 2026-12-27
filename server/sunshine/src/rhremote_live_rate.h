/**
 * @file src/rhremote_live_rate.h
 * @brief Per-stream feedback for a low-latency desktop encoder.
 */
#pragma once

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <optional>

namespace rhremote {
  /**
   * @brief The control thread owns feedback. The encoder reads one atomic target.
   * Keep driver calls out of the network thread and never share counters between peers.
   */
  class live_rate {
  public:
    using clock = std::chrono::steady_clock;  ///< Monotonic time, independent of clock sync.

    /** @brief A completed receiver feedback window. */
    struct sample {
      int target;  ///< Video target, excluding audio and FEC.
      int kbps;  ///< Measured encoded payload, excluding wire overhead.
      int rtt;  ///< Smoothed control round trip, milliseconds.
      unsigned recovered;  ///< Reports of corrected packet gaps.
      unsigned lost;  ///< Unrecoverable FEC blocks.
      unsigned repairs;  ///< Decoder refresh requests.
      unsigned fresh;  ///< Non-duplicate captures.
      const char *reason;  ///< Reason for change or hold.
    };

    /** @brief Start below the negotiated ceiling. @param ceiling Video kbps after protocol overhead. */
    explicit live_rate(int ceiling):
        high(std::clamp(ceiling, 1, 300000)),
        low(std::min(high, std::max(400, high / 12))),
        goal(std::max(low, high * 3 / 4)) {
    }

    /** @brief Return the latest target in kbps. */
    int target() const {
      return goal.load(std::memory_order_relaxed);
    }

    /** @brief Count one successfully sent video frame. @param size Payload bytes. */
    void sent(std::size_t size, bool captured = true) {
      bytes.fetch_add(size, std::memory_order_relaxed);
      frames.fetch_add(1, std::memory_order_relaxed);
      if (captured) {
        fresh_frames.fetch_add(1, std::memory_order_relaxed);
      }
    }

    /** @brief Record an explicit request for decoder recovery on the control thread. */
    void repair() {
      ++repairs;
    }

    /**
     * @brief Account for one distinct FEC block even when status messages are duplicated.
     * @param frame Frame index on the wire.
     * @param block Zero-based block within the frame.
     * @param data Number of data shards.
     * @param received Received data shards.
     * @param parity Received parity shards.
     */
    void fec(uint32_t frame, unsigned block, unsigned data, unsigned received, unsigned parity) {
      if (!data || data > 255 || received > data || parity > 255 || block > 3) {
        return;
      }
      if (seen && frame != last_frame && (frame - last_frame) >= 0x80000000U) {
        return;
      }
      if (frame != last_frame) {
        last_frame = frame;
        seen = 0;
      }
      if (seen & (1U << block)) {
        return;
      }
      seen |= 1U << block;
      if (received + parity < data) {
        ++lost;
      } else if (received < data) {
        ++recovered;
      }
    }

    /**
     * @brief Advance only on a fresh authenticated client heartbeat.
     * @param now Monotonic arrival.
     * @param rtt ENet round-trip estimate in milliseconds.
     * @return One telemetry record per complete interval.
     */
    std::optional<sample> ping(clock::time_point now, unsigned rtt) {
      using namespace std::chrono;
      if (!start || now - *start > seconds(3)) {
        start = now;
        bytes.exchange(0);
        frames.exchange(0);
        fresh_frames.exchange(0);
        recovered = lost = repairs = stable = queued = idle = cooldown = 0;
        previous_repair = false;
        base = 0;
        return std::nullopt;
      }
      const auto elapsed = duration_cast<milliseconds>(now - *start).count();
      if (elapsed < 1000) {
        return std::nullopt;
      }
      start = now;
      int next = target();
      const int kbps = static_cast<int>(std::min<uint64_t>(1000000, bytes.exchange(0) * 8 / elapsed));
      const auto count = frames.exchange(0);
      const auto fresh = fresh_frames.exchange(0);
      const int delay = static_cast<int>(std::min(rtt, 5000U));
      const auto damaged = lost;
      const auto corrected = recovered;
      const auto requests = repairs;
      recovered = lost = repairs = 0;
      const char *reason = "hold";
      // ENet rounds sub-millisecond LAN samples down to zero. The heartbeat
      // timeout above, not a zero RTT, signals missing feedback.
      const int measured = std::max(1, delay);
      base = base ? std::min(base, measured) : measured;
      const bool pressure = measured > base + std::max(18, base / 3);
      queued = pressure ? std::min(queued + 1, 3U) : 0;
      // Small desktop changes need not saturate the current bitrate.
      const bool active = count >= 5 && fresh && (kbps >= next / 6 || fresh >= 5);
      const bool needs_repair = requests && (previous_repair || pressure || corrected || requests >= 3);
      previous_repair = requests != 0;
      idle = !active ? std::min(5U, idle + 1) : 0;
      if (damaged || needs_repair || corrected >= std::max(3U, count / 10) || (queued >= 2 && active)) {
        const bool severe = damaged || needs_repair || queued >= 2;
        next = std::max(low, next * (severe ? 70 : 85) / 100);
        reason = damaged ? "loss" : needs_repair ? "repair" : queued >= 2 ? "queue" : "fec";
        stable = queued = 0;
        cooldown = 3;
      } else if (idle >= 4 && next > high / 2) {
        next = std::max(low, high / 2);
        reason = "idle";
        stable = 0;
      } else if (cooldown || !active || pressure || requests || corrected > 1) {
        stable = 0;
        if (cooldown) {
          --cooldown;
        }
      } else if (++stable >= 2) {
        next = std::min(high, next + std::max(100, next / (next < high / 2 ? 3 : 6)));
        reason = "probe";
        stable = 0;
      }
      goal.store(next, std::memory_order_relaxed);
      return sample {next, kbps, delay, corrected, damaged, requests, fresh, reason};
    }

  private:
    const int high;  ///< Negotiated upper bound.
    const int low;  ///< Minimum, bounded by negotiated rate even on narrow relays.
    std::atomic<int> goal;  ///< Only the control thread publishes changes.
    std::atomic<uint64_t> bytes {0};  ///< Sender payload since last heartbeat interval.
    std::atomic<unsigned> frames {0};  ///< Number of submitted frames.
    std::atomic<unsigned> fresh_frames {0};  ///< Non-duplicate frames.
    std::optional<clock::time_point> start;  ///< Interval origin.
    uint32_t last_frame = 0;  ///< Newest FEC frame.
    unsigned seen = 0;  ///< Already counted FEC blocks.
    unsigned lost = 0;  ///< Recovery signals.
    unsigned repairs = 0;  ///< Explicit decoder requests.
    bool previous_repair = false;  ///< Consecutive requests suggest persistent damage.
    unsigned recovered = 0;  ///< Correctable packet gaps.
    unsigned stable = 0;  ///< Consecutive clean busy intervals.
    unsigned queued = 0;  ///< Consecutive high-delay intervals.
    unsigned idle = 0;  ///< Intervals with little video.
    unsigned cooldown = 0;  ///< Probing holdoff after reducing rate.
    int base = 0;  ///< Minimum observed delay since the last heartbeat gap.
  };
}  // namespace rhremote

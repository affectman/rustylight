// Frames between the decoder and the display's refresh, for presentation on a display link.
//
// Without a reserve every refresh shows the newest decoded frame and drops the older ones: the
// picture never lags, but two frames that arrive within one refresh show only the second.
//
// With a reserve (smooth presentation) each refresh shows the oldest frame, so frames that
// arrive close together are shown one after the other. How much may wait follows Moonlight's
// pacer (moonlight-qt, pacer.cpp, handleVsync): up to three frames while the queue ran dry at
// least once within the last half second, that is while the stream arrives unevenly; one when
// frames have kept arriving ahead of the display, so latency does not build up. Moonlight keeps
// the reserve only for a stream as fast as the display, and so does this.
//
// Plain C++ without Apple types: tested on every platform (tests/frame_pacer.cpp).
#pragma once
#include <cstddef>
#include <deque>
#include <optional>
#include <vector>

namespace rl_video {

template <class Frame>
class FramePacer {
public:
    // Moonlight's MAX_QUEUED_FRAMES.
    static constexpr std::size_t kMaxQueued = 3;

    // `reserve`: smooth presentation (see above). `history`: the refreshes in half a second.
    FramePacer(bool reserve, std::size_t history)
        : reserve_(reserve), history_(history > 0 ? history : 1) {}

    // A decoded frame. A full queue gives up its oldest frame first, for the caller to release.
    std::optional<Frame> push(Frame frame) {
        std::optional<Frame> dropped;
        if (queue_.size() >= kMaxQueued) {
            dropped = queue_.front();
            queue_.pop_front();
        }
        queue_.push_back(frame);
        return dropped;
    }

    // One refresh of the display. Frames given up to bound the latency go to `dropped`; the
    // result is the frame to show now, if there is one.
    std::optional<Frame> refresh(std::vector<Frame>& dropped) {
        std::size_t target = 1;
        if (reserve_) {
            lengths_.push_back(queue_.size());
            while (lengths_.size() > history_) lengths_.pop_front();
            for (std::size_t length : lengths_) {
                if (length <= 1) {
                    target = kMaxQueued;
                    break;
                }
            }
        }
        while (queue_.size() > target) {
            dropped.push_back(queue_.front());
            queue_.pop_front();
        }
        return take();
    }

    // The next frame without counting a refresh: for a frame that arrived after the refresh
    // found the queue empty but before the display needed the picture.
    std::optional<Frame> take() {
        if (queue_.empty()) return std::nullopt;
        Frame frame = queue_.front();
        queue_.pop_front();
        return frame;
    }

    // Everything still waiting, for the caller to release.
    void drain(std::vector<Frame>& out) {
        out.insert(out.end(), queue_.begin(), queue_.end());
        queue_.clear();
        lengths_.clear();
    }

    bool empty() const { return queue_.empty(); }
    std::size_t size() const { return queue_.size(); }

private:
    bool reserve_;
    std::size_t history_;
    std::deque<Frame> queue_;
    std::deque<std::size_t> lengths_;
};

}  // namespace rl_video

#include "../frame_pacer.hpp"
#undef NDEBUG
#include <cassert>
#include <vector>

using rl_video::FramePacer;

// The frames a run of refreshes shows, -1 for a refresh with nothing new.
static std::vector<int> shown;
static std::vector<int> dropped;

static void refresh(FramePacer<int>& pacer) {
    auto frame = pacer.refresh(dropped);
    shown.push_back(frame ? *frame : -1);
}

static void reset() {
    shown.clear();
    dropped.clear();
}

int main() {
    // Without a reserve the newest frame wins: two frames within one refresh show only the second.
    {
        reset();
        FramePacer<int> pacer(false, 60);
        pacer.push(1);
        pacer.push(2);
        refresh(pacer);
        refresh(pacer);
        assert((shown == std::vector<int>{2, -1}));
        assert((dropped == std::vector<int>{1}));
    }

    // With a reserve, once the stream has run dry within half a second, frames that arrive
    // together are shown one per refresh and none is lost.
    {
        reset();
        FramePacer<int> pacer(true, 4);
        pacer.push(1);
        refresh(pacer);  // one waiting: the stream is not ahead of the display
        pacer.push(2);
        pacer.push(3);   // two within one refresh, as over an uneven network
        refresh(pacer);
        refresh(pacer);
        refresh(pacer);
        assert((shown == std::vector<int>{1, 2, 3, -1}));
        assert(dropped.empty());
    }

    // Frames that keep arriving ahead of the display for half a second are cut back to one, so
    // the latency does not grow.
    {
        reset();
        FramePacer<int> pacer(true, 2);
        int next = 1;
        pacer.push(next++);
        refresh(pacer);  // shows 1; the history now holds a short queue
        for (int i = 0; i < 6; ++i) {
            pacer.push(next++);
            pacer.push(next++);
            refresh(pacer);
        }
        // Once the history window holds only queues of two or more, every refresh keeps one.
        assert(pacer.size() <= 1);
        assert(!dropped.empty());
        // What is shown still goes forward in order.
        for (std::size_t i = 1; i < shown.size(); ++i) assert(shown[i] > shown[i - 1]);
    }

    // The queue never holds more than three: the oldest goes first.
    {
        FramePacer<int> pacer(true, 4);
        assert(!pacer.push(1));
        assert(!pacer.push(2));
        assert(!pacer.push(3));
        auto out = pacer.push(4);
        assert(out && *out == 1);
        assert(pacer.size() == 3);
        std::vector<int> rest;
        pacer.drain(rest);
        assert((rest == std::vector<int>{2, 3, 4}));
        assert(pacer.empty());
    }

    // A frame that comes after the refresh found nothing is taken without counting a refresh.
    {
        FramePacer<int> pacer(true, 4);
        std::vector<int> none;
        assert(!pacer.refresh(none));
        pacer.push(7);
        auto late = pacer.take();
        assert(late && *late == 7);
        assert(pacer.empty());
    }
    return 0;
}

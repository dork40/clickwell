"""tests/live/mouse_lag.py finds a mouse that goes on reporting, but only tiny steps."""
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "live"))
import mouse_lag as ml  # noqa: E402


def moving(seconds, start, counts):
    """900 reports a second; `counts(t)` in each, give or take."""
    rnd = random.Random(1)
    return [(start + i / 900, max(1, round(counts(i / 900) * rnd.uniform(0.6, 1.4)))) for i in range(int(seconds * 900))]


def test_tiny_steps_after_a_frame_are_found_although_the_reports_go_on():
    got = moving(8, 1000.0, lambda t: 1.5 if t < 2.0 else 10)
    assert 850 < ml.summary(got)["rate"] < 950                      # all that was looked at before
    took, slow, fast = ml.crawl(ml.tenths(got), 1000.0)
    assert abs(took - 2.0) < 0.15 and slow < 2 and fast > 8


def test_an_ordinary_hand_is_not_called_slow():
    import math
    for speed in (lambda t: 10, lambda t: 8 + 6 * math.sin(4 * t), lambda t: 2, lambda t: 12 if t < 2 else 3):
        assert ml.crawl(ml.tenths(moving(8, 1000.0, speed)), 1000.0) is None


def test_the_stop_of_a_store_is_seen():
    a, b = moving(1, 10.0, lambda t: 9), moving(1, 12.2, lambda t: 9)
    assert abs(ml.stop(a + b) - 1.2) < 0.01 and ml.crawl(ml.tenths(a + b), 10.0) is None

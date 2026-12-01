"""Native range values exposed through AT-SPI."""

import gi

from harness import AccessibilityBridgeTestCase
from harness import find_all_by_role
from harness import supports_interface
from harness import wait_for

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


class RangeValueTests(AccessibilityBridgeTestCase):
    FIXTURE = "range-values.html"

    def test_range_values(self):
        sliders = find_all_by_role(self.doc, "slider")
        self.assertEqual(
            [slider.get_name() for slider in sliders], ["Mixer volume", "Default range", "Continuous range"]
        )
        for slider, expected in zip(sliders, [(25, 5, 85, 5), (50, 0, 100, 1), (2.5, 0, 100, 0)]):
            with self.subTest(slider=slider.get_name()):
                self.assertTrue(supports_interface(slider, "value"))
                self.assertEqual(
                    (
                        Atspi.Value.get_current_value(slider),
                        Atspi.Value.get_minimum_value(slider),
                        Atspi.Value.get_maximum_value(slider),
                        Atspi.Value.get_minimum_increment(slider),
                    ),
                    expected,
                )

    def test_set_range_value(self):
        slider = find_all_by_role(self.doc, "slider")[0]
        self.assertTrue(supports_interface(slider, "value"))
        self.addCleanup(Atspi.Value.set_current_value, slider, 25)
        (events,) = find_all_by_role(self.doc, "button")
        Atspi.Value.set_current_value(slider, 40)
        self.assertTrue(wait_for(lambda: Atspi.Value.get_current_value(slider) == 40))
        self.assertTrue(wait_for(lambda: events.get_name() == "Events input change"))
        Atspi.Value.set_current_value(slider, 40)
        Atspi.Value.set_current_value(slider, 45)
        self.assertTrue(wait_for(lambda: events.get_name() == "Events input change input change"))

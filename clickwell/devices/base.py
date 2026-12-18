"""What every hardware provider's device looks like to the UI.

caps is a set drawn from: "lighting", "effects", "dpi", "rate", "buttons".
Methods for a capability are only called when it's in caps.
"""


class Device:
    provider = "?"
    name = "?"
    id = "?"
    caps = frozenset()
    effects = ()          # effect names for the dropdown
    persistent = True     # settings survive a replug without Clickwell running

    def default_effect(self):
        return self.effects[0] if self.effects else ""

    # lighting: rgb tuple 0-255, brightness 5-100, effect name, on/off
    def set_light(self, rgb, brightness=100, effect=None, on=True, save=False):
        raise NotImplementedError

    # performance
    def dpi_choices(self):
        return []

    def get_dpi(self):
        return None

    def set_dpi(self, dpi):
        raise NotImplementedError

    def rate_choices(self):
        return []

    def get_rate(self):
        return None

    def set_rate(self, hz):
        raise NotImplementedError

    # buttons: list of (index, current action label); actions: list of (key, label)
    def buttons(self):
        return []

    def button_actions(self):
        return []

    def set_button(self, index, action_key):
        raise NotImplementedError

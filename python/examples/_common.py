"""What the examples share: the profile they run on, the gains, and the optional figure.

With ``EZSDR_PROFILE`` unset the examples run in simulation: the server's default profile (an X3x0 in software, its transmit channel
coupled to its receive channel) with the environment an example asks for, which lives in a JSON file of ``env/`` and not in the
example's code (EA-18). With ``EZSDR_PROFILE`` set the server (``EZSDR_SERVER``, built with ``--features uhd``) uses that profile, so
the examples pass none and run unchanged on the hardware; what a file of ``env/`` says is then not in force, and the values an
example compares its results with (the file's ``expect``) are not known: ``profile`` returns them empty.

Everything here reads the environment variables when it is called, not when it is imported.
"""

import copy
import json
import os

import ezsdr

ENV_DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "env")
# The simulated radio's own transmit path delay in samples: a value of the simulation, not a property of a radio (spec 09 MR-44).
SIM_PATH_DELAY = 45


def on_hardware():
    return bool(os.environ.get("EZSDR_PROFILE"))


def tx_gain_db():
    """The transmit gain in dB an example asks for when it does not sweep it: ``EZSDR_TX_GAIN_DB``, default 0."""
    return float(os.environ.get("EZSDR_TX_GAIN_DB", "0"))


def rx_gain_db():
    return float(os.environ.get("EZSDR_RX_GAIN_DB", "0"))


def tx_gains(simulated):
    """The transmit gains (dB) a sweeping example runs at. ``EZSDR_TX_GAINS`` (comma-separated) names them, and nothing else chooses a
    gain for a transmitter on hardware: without it a hardware run is one point at ``EZSDR_TX_GAIN_DB``. In simulation ``simulated`` is the default."""
    named = os.environ.get("EZSDR_TX_GAINS")
    if named:
        return [float(g) for g in named.split(",")]
    if on_hardware():
        print(f"one point at {tx_gain_db()} dB (EZSDR_TX_GAIN_DB); set EZSDR_TX_GAINS=g1,g2,... to sweep the transmit gain: attenuators first")
        return [tx_gain_db()]
    return list(simulated)


def profile(name, runs_dir=None, *, feed=True):
    """``(profile, expect)``: the default profile with the environment of ``env/<name>.json`` merged into its ``environment`` (a member that
    is an object replaces the default's members of the same names, any other member replaces the default's), and the file's ``expect``.
    ``feed=False`` takes the recorder's feed out, as a Spec Run (``ezsdr.run``) wants. ``(None, {})`` on hardware: the server's profile
    is used as written. The profile read back names the reading connection's Session directory as the capture Sink's ``dir``, so it is
    replaced by ``<runs_dir>/captures``: every Run given this profile writes its capture files there (its Manifest names each one), as
    a hardware profile's fixed ``dir`` does, not in its own Session directory (issue #143)."""
    if on_hardware():
        return None, {}
    with open(os.path.join(ENV_DIR, name + ".json")) as f:
        document = json.load(f)
    with ezsdr.connect(runs_dir=runs_dir) as sdr:  # the server holds the default profile; a connect reads it back
        profile = copy.deepcopy(sdr.profile)
    for section, members in document["environment"].items():
        if isinstance(members, dict) and isinstance(profile["environment"].get(section), dict):
            profile["environment"][section].update(members)
        else:
            profile["environment"][section] = members
    captures = os.path.abspath(os.path.join(runs_dir or "ezsdr-runs", "captures"))  # the server's default runs directory is in its working directory, which is ours
    for binding in profile["bindings"].values():
        if "dir" in binding.get("selector", {}):
            binding["selector"]["dir"] = captures
        if not feed:
            binding.pop("feed", None)
    return profile, document["expect"]


def pyplot():
    """``matplotlib.pyplot`` for a figure saved to a file, or ``None`` (with a line saying so) when it is not installed."""
    try:
        import matplotlib

        matplotlib.use("Agg")
        import matplotlib.pyplot as plt

        return plt
    except ImportError:
        print("matplotlib is not installed: numbers only")
        return None


def save(plt, fig, name):
    """Saves ``fig`` as ``name`` in ``EZSDR_FIGURES`` (default: the current directory) and prints where."""
    path = os.path.join(os.environ.get("EZSDR_FIGURES", "."), name)
    fig.tight_layout()
    fig.savefig(path, dpi=120, bbox_inches="tight")
    plt.close(fig)
    print(f"figure: {path}")

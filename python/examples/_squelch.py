"""The graph the examples that need the example embedding server share (EA-7, EA-10): the default profile with its recorder ``rec`` fed from a squelch component ``sq``.

The squelch is a demonstration of a component a Session feeds a Sink from, not a product API (README): the shipped ``ezsdr-server`` has no implementation of it (NX-3),
``ezsdr-example-server`` (``cargo build -p ezsdr-acceptance --bin ezsdr-example-server``, named by ``EZSDR_EXAMPLE_SERVER``) has. It passes the 2 000-sample blocks of the
radio's receive stream in which some sample's power is above its ``threshold`` and leaves the others out; each block it leaves out is a gap of cause ``Omitted``.
The profile and the ``session_spec`` name the component and its ports alike (EA-10): ``sq`` with the ports ``rx`` and ``out``. What names the server's executor and the component's
implementation is in ``env/squelch.json`` (EA-18: no example's code names a binding).
"""

import copy
import json
import os

import ezsdr

BLOCK = 2000  # the squelch decides per block of this many samples
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "env", "squelch.json")) as _f:
    _SQUELCH = json.load(_f)
THRESHOLD = _SQUELCH["threshold_key"]


def example_server():
    """The example server's path: ``EZSDR_EXAMPLE_SERVER``, or ``ezsdr.Error`` saying how to build it."""
    path = os.environ.get("EZSDR_EXAMPLE_SERVER")
    if not path:
        raise ezsdr.Error("EZSDR_EXAMPLE_SERVER is not set: build ezsdr-example-server (`cargo build -p ezsdr-acceptance --bin ezsdr-example-server`) and name the binary")
    return path


def _end(component, port):
    return {"component": component, "port": port}


def documents(base, threshold=0.1, port="rx0"):
    """``(profile, session_spec)``: ``base`` (a default profile) with ``rec`` fed from the squelch ``sq``, which listens on the radio's ``port``, and the Spec that has the squelch."""
    profile = copy.deepcopy(base)
    module = profile["placements"]["links"][0]["link"]
    profile["bindings"]["exec"] = copy.deepcopy(_SQUELCH["executor_binding"])
    profile["bindings"]["rec"]["feed"] = {"port": _end("sq", "out"), "policy": "drop_oldest", "capacity": 64}
    profile["placements"] = {
        "links": [{"link": module, "from": _end("radio", port), "to": _end("sq", "rx")}, {"link": module, "from": _end("sq", "out"), "to": _end("rec", "in")}],
        "islands": [{"id": {"node": 0, "local": 0}, "executor": "exec", "components": [{"component": "sq", "memory_domain": {"node": 0, "local": 0}}]}],
    }
    squelch = copy.deepcopy(_SQUELCH["component"])
    squelch["params"][0]["default"] = threshold
    spec = {"version": 1, "graph": {"components": {"sq": squelch}, "links": [{"from": _end("radio", port), "to": _end("sq", "rx"), "policy": "drop_oldest", "capacity": 64}]}}
    return profile, spec

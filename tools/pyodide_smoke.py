"""What the Pyodide smoke test runs, in Pyodide and natively: the same output on both.

It reads an ODD, judges values against it, packs it into its archive and back, and
draws a seeded batch of cases. It prints one JSON document; `tools/smoke_pyodide.mjs`
runs it in Pyodide and compares that with the document a native build printed:

    python tools/pyodide_smoke.py > native.json
    node tools/smoke_pyodide.mjs native.json

A draw must be the same on wasm32 as on a 64-bit host (`Sampler::index_below`), so the
cases are compared exactly.
"""

from __future__ import annotations

import json

import openodd
from openodd import Backend, OddKnob, OddSampler

ODD = """
TAXONOMY:
  rain: [none, light, heavy]
  gap: float length
MODULES:
  bound:
    EXCLUDE_AND:
      rain: heavy
      gap: "< 10 m"
  wet:
    INCLUDE_AND:
      rain: heavy
"""


def rain(context):
    return context.get("rain")


def backend() -> Backend:
    return Backend(
        probes={"rain": (rain, "")},
        readers={"measure": lambda key: ((lambda c: c.get(key)), "m")},
        knobs={rain: OddKnob("env.rain", values={"none": 0, "light": [1, 30], "heavy": [70, 100]})},
    )


def main() -> None:
    odd = openodd.load_openodd(
        ODD,
        bindings={"rain": {"probe": "rain"}, "gap": {"measure": "gap_m", "buckets": [0, 10, 20, 40]}},
        situations={"wet": {}},
        name="o",
        backend=backend(),
    )
    # tar and flate2 (the `native` feature) in the browser too.
    again = openodd.load_odd_archive(odd.archive(), backend=backend())
    assert again.revision == odd.revision, (again.revision, odd.revision)

    sampler = OddSampler(
        odd,
        controls={"gap_m": OddKnob("scenario.gap", range=(2, 35))},
        seed=1,
        backend=backend(),
    )
    cases = sampler.sample(20)
    for case in cases:
        assert not (case.buckets["rain"] == "heavy" and case.values["gap"] < 10), case

    print(
        json.dumps(
            {
                "version": openodd.__version__,
                "revision": odd.revision,
                "cases": [{"buckets": c.buckets, "overrides": list(c.overrides)} for c in cases],
            },
            sort_keys=True,
        )
    )


if __name__ == "__main__":
    main()

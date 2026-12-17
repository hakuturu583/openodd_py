# openodd_py

[ASAM OpenODD 1.0](https://www.asam.net/standards/detail/openodd/) for Python, on a Rust core.

- Read an ODD from OpenODD YAML (taxonomy, modules, `IMPORT`, unit conversions) and a
  *binding* file saying how each concept is measured. `openodd-taxonomy-units model.xml`
  writes the units an EA taxonomy model defines (tier4/taxonomy's `taxonomy_master.xml`)
  as the `conversion:` block an ODD imports. `openodd-taxonomy-check reference.yaml --odd
  my.binding.yaml --rules rules.yaml` lists the concepts they use that a shared taxonomy lacks
  or declares otherwise -- and drafts the issue proposing each missing one.
- Judge values against it with OpenODD's three-valued, missing-value semantics, and work
  out which buckets of each attribute lie outside it.
- **Export** it as RDF: `odd.to_turtle()` / `openodd-ttl odd.yaml` writes its modules,
  their conditions and its attributes in Turtle, for an ontology or a SPARQL query to
  read next to its own triples ([docs/rdf.md](docs/rdf.md)).
- **Version** it: an ODD's revision is the digest of the transmission it was read from
  (see [docs/versioning.md](docs/versioning.md)), and the transmission packs into a
  deterministic archive the ODD reads back from exactly.

- **Cover** what runs drive: `CoverageCollector` samples cover items and the ODD's
  attributes step by step (hits, seconds, metres, entries, `min_stay`, situations,
  steps outside the ODD) and writes a coverage file; `merge_coverage` /
  `openodd-coverage` merge any number into a report, and `--export-cod` writes each
  run's ODD samples as an OpenODD COD table (section 8.3) with its manifest and
  taxonomy.
- **Sample** the next runs from the ODD (`OddSampler`), aimed at what coverage
  left uncovered, or with a share of them in chosen modules -- 30% in `heavy_rain`
  ([docs/weighted_sampling.md](docs/weighted_sampling.md)).
- **Find flaky cases**: `FlakySearch` learns where runs pass and fail (Gaussian-process
  classification in the Rust core) and draws part of each batch where a small change
  flips the outcome, keeping the sampler's own policy for the rest. Each case gets
  `flip_probability`, `instability_confidence` and `robustness_radius`
  ([docs/flaky.md](docs/flaky.md)). A run's coverage file can record its case, the
  predicted flakiness and its outcome; the merged report reassesses them, and the next
  campaign's search starts from them.
- **See it**: `CoverageView` renders an ODD matrix -- any two attributes, coloured
  flaky / fails / passes / outside the ODD / not sampled -- that drills into a cell
  for the next two, as an HTML component other tools embed or a standalone page
  (`openodd-coverage --html`); the `openodd-coverage-view` crate
  ([docs/coverage_view.md](docs/coverage_view.md)).
- **See the drawn cases**: `CasePlot` places every case of a sampled sweep at the
  values it was drawn with -- any two attributes of its space, ODD bucket edges as
  grid lines -- as a pass dot, a fail cross or a flaky ring with `passes/runs`,
  over a faint background of the pass probability the flaky model fitted to the
  runs predicts there (red low, yellow ~50% / unstable, green high), with a table of the cases run more than once; embeddable like `CoverageView`, or a page (`openodd-coverage
  --cases-html`) ([docs/case_plot.md](docs/case_plot.md)).
- **Drawn vs measured**: the case plot can place cases by what the run *measured* at its
  start instead of what the sampler *drew*, and the scenario-realisation view shows,
  per attribute, how far the scenario staged each run from its draw -- bias, MAE,
  bucket hit rate, and the knob correction a least-squares fit suggests
  (`CasePlot.drift_html`, `openodd-coverage --drift-html`;
  [docs/drift.md](docs/drift.md)).
- **In the browser**: both views compile to WebAssembly (`crates/openodd-wasm`): a web
  page computes the matrix and the case plot -- the flaky model's background included --
  from coverage JSON on the client, with live axis pickers; no Python, no server
  ([docs/wasm.md](docs/wasm.md), demo in [examples/wasm-viewer](examples/wasm-viewer)).
- **Edit an ODD in the browser, visually**: `crates/openodd-editor` draws the ODD
  as it is edited, with this library's reader compiled to WebAssembly:
  - a graph of roots, modules and the attributes they test;
  - a map of any two attributes;
  - each attribute's domain, allowed or excluded;
  - number lines whose condition ends you drag;
  - a test drive judging values live.

  Its **Rules** mode edits a backend's [rule files](docs/rules.md) as forms:
  each part's distribution drawn over its input with draggable points, its
  values as a table, and each quantity's distribution as the inputs move. Its
  **Graph** mode edits the same rules as a factor graph: drag a variable onto
  a factor to make it read the variable, quantities chaining into others. Load measured rows as JSON and **Fit** the graph to
  them by maximum likelihood, in the browser. Its **Binding** mode edits how each attribute is measured. With
  a backend's manifest (`Backend.manifest()`), it follows each attribute from
  the ODD through the binding and the backend's knobs to the rules that read
  it. It is written in Rust and Leptos, with no server
  ([docs/editor.md](docs/editor.md), demo at
  [hakuturu583.github.io/openodd_py](https://hakuturu583.github.io/openodd_py/)).
- **Comparing two sets on one ODD**: the same views with two sets of runs laid over one
  another -- a baseline and, say, the next version of the software -- each cell and each
  case split in two and outlined by how its failure rate moved, behind the cases the
  change of the predicted pass rate ([docs/compare.md](docs/compare.md)).
- **Test report**: `openodd-test-report runs/ -o report.html` lays a campaign's coverage
  files out as one HTML page -- verdict, results per scenario, every failed run, ODD
  coverage, flakiness and the interactive views -- with an analysis Claude writes through
  the Claude Agent SDK. Claude reads the report only through tools of its own, and
  follows the `odd-test-analysis` skill, which ships in the package as a Claude Code
  plugin along with the prompts (`pip install "openodd-py[agent]"`; `TestReport`, `openodd.agent.analyze`;
  [docs/test_report.md](docs/test_report.md)).
- **Find flaky regions of the ODD**: the merged report counts, per ODD cell, the runs
  that drove through it, how many failed (with a 95% Wilson interval) and how many
  failed *in* it, per scenario and environment (`CoverageReport.cell_flakiness`,
  [docs/flaky.md](docs/flaky.md#flakiness-per-odd-cell)).
- **Weigh importance-sampled runs**: a run that records its likelihood ratio
  (`record_outcome(passed, weight=...)`, NADE's weight say) counts in the merged
  report's naturalistic failure rate per scenario and environment -- the mean of the
  weighted failures, its 95% interval, the relative half width it has converged to and
  Kish's effective number of runs (`CoverageReport.weighted_outcomes`,
  [docs/flaky.md](docs/flaky.md#weighted-outcomes)).

- **Write an ODD in Python** instead of YAML (`OddDefinition`, `OddAttribute`,
  `OddModule`), register it by name (`register_odd`, the `openodd.odds` entry point
  group), and let users pick one by a string -- a bundled or registered name, a `.yaml`
  file or `package.module:function` (`resolve_odd`;
  [docs/python_odd.md](docs/python_odd.md)).

What measures the attributes -- a simulator, a recorded log -- is the application's
*backend*: a subclass of `openodd.Backend` naming its probes, how a run sets an
attribute (`knob`), and where the ego is (`position`, `geolocation`). Everything
else is this library's.

- **Derive with rules**: what a run's settings do to the rest of it -- a
  simulator's rain to the road's grip -- a backend may write as conditional
  distributions in YAML (`Rules`, evaluated in the Rust core): per quantity, a
  distribution's parameters at points of its inputs, interpolated between them;
  a quantity may read another, so the rules form a graph (`Rules.sample`).
  It holds its own (`Backend.rules`), a run reads another file over them
  (`Backend.use_rules`), `Backend.derived_range("tire_friction", {"water": 70})`
  gives the range and `Backend.derived_at(..., quantile)` the value a run draws
  ([docs/rules.md](docs/rules.md)). **Fit them to data**: `Rules.fit(rows)`
  (or `openodd-rules-fit rules.yaml drives.csv -o fitted.yaml`) estimates
  every parameter at every point by maximum likelihood from values measured
  together in the real world, factor by factor through the graph -- holding
  what the rule file (`fixed:`) or the call (`fixed=[...]`) says must not
  move -- and writes
  the fitted rules as a file extending the original
  ([docs/rules.md](docs/rules.md#fitting-to-data)). In the browser, `RulesView` draws them as an
  embeddable component: each part's distribution over its input, and the
  quantity's at the inputs chosen ([docs/wasm.md](docs/wasm.md#rules)).

A `default` ODD ships with the package (`openodd.bundled_odd()`,
[python/openodd/odds/default](python/openodd/odds/default)): every attribute a road-vehicle
simulator commonly measures, after ISO 34503, and no modules. Its taxonomy is a subset of
tier4/taxonomy's, under upstream's ids (`default.yaml`); what upstream lacks yet is in
`pending_upstream.yaml`. Its binding names the probes a backend provides (`ego_speed_kph`,
`rainfall_rate_mm_h`, ...); its revision changes only when its files do.

```python
import openodd

backend = openodd.Backend(probes={"speed_kph": (read_speed, "km/h")})
odd = openodd.load_odd_binding("urban.yaml", backend=backend)
verdict = odd.evaluate(odd.sample(context))
odd.revision   # sha256 of the files it was read from
odd.archive()  # those files as a deterministic .tar.gz

collector = openodd.CoverageCollector(items, odd=odd, backend=backend)
collector.start(context, 0.0)
collector.tick(context, 0.05)  # after every step
collector.end(context, 0.05)
collector.write(Path("run_coverage.json"), "my_scenario")
```

### Coverage

A coverage document records, besides each item's buckets, how a run spent its
time across the ODD's buckets: `OddCells` adds up steps, seconds and metres per
*cell* -- one bucket of each attribute, as its cover item buckets it -- so a
consumer can slice runs by any attributes without the per-step values:

```python
cells = openodd.OddCells(odd)
cells.add(values, seconds=dt, meters=ds)   # every step: each attribute's value
cells.to_dict()
# {"attributes": ["speed", "rain"], "rows": [[["[30, 60]", "heavy"], 812, 40.6, 588.2], ...]}
```

A missing value is `<missing>`, a number outside the buckets `<below>` / `<above>`.
Each item's definition (`describe()`) names the measure its coverage is read from
(`amount`: `hits`, `counted.seconds`, ...) and, for an ODD attribute's item, the
attribute (`attribute`). `openodd.__version__` is the installed version, for
coverage files to say what wrote them.

## Development

```bash
uv venv && uv pip install maturin pytest hypothesis pyyaml
maturin develop
cargo test --workspace && pytest
```

A Pyodide wheel (`cp310-abi3-pyemscripten_*_wasm32`) builds with
[pyodide-build](https://pypi.org/project/pyodide-build/), its cross-build
environment and emsdk installed (`pyodide xbuildenv install`,
`pyodide xbuildenv install-emscripten`), and Rust's `wasm32-unknown-emscripten`
target: `pyodide build`. It has the `native` feature without the file lock of
git sources (no `git` to run there). A draw is the same on wasm32 as on a
64-bit host (`Sampler::index_below`); a fitted model can differ in the last
digits, where the platforms' `libm` round differently.

The Pyodide wheel is published to PyPI and the GitHub release with the native ones,
from the first release after v0.48.0 on (the `v*` tag that release cuts), so
micropip installs it by version: `await micropip.install("openodd-py==X.Y.Z")`.
It is built for Pyodide 314.0.8 (CPython 3.14, Emscripten 5.0.3, platform
`pyemscripten_2026_0_wasm32`). Before it is published,
[`pyodide.yml`](.github/workflows/pyodide.yml) runs `tools/pyodide_smoke.py` in
it under Node (`tools/smoke_pyodide.mjs`) and fails unless the output -- an ODD's
revision, its archive read back, a seeded batch of cases -- is the same as a native
build's. It also runs on pull requests that touch the build.

## Releasing

Releases are cut by labels, as in simple_lanelet2. Put exactly one of
`release:major`, `release:minor` or `release:patch` on a PR; when it is merged into
`main`, the [release workflow](.github/workflows/release.yml) bumps the version in
`Cargo.toml` and `Cargo.lock` with `tools/bump_version.py`, commits
`chore(release): vX.Y.Z` and tags it, runs the tests again, builds the wheels (Linux
x86_64/aarch64, macOS universal2, Windows x64, and Pyodide `pyemscripten_*_wasm32`
through [`pyodide.yml`](.github/workflows/pyodide.yml), which it calls with the tag)
and the sdist, tests each wheel, and attaches them to a
GitHub release with generated notes, and publishes them to PyPI with Trusted
Publishing. A PR without a label releases nothing. The
[release label check](.github/workflows/release-label.yml) runs on every PR: it creates any missing `release:*` label, fails if the PR carries more than one, and
says in its summary which release the merge will cut.

A hand-pushed `v*` tag is built and published the same way (its version must match
`Cargo.toml`), and running the workflow by hand builds everything without publishing.

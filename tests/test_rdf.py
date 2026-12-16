"""An ODD as RDF (src/rdf.rs, python/openodd/rdf.py): the Turtle parses, and
says what the ODD does."""

from __future__ import annotations

from pathlib import Path

import pytest

import openodd
from openodd import Backend

rdflib = pytest.importorskip("rdflib")

ODD = rdflib.Namespace(openodd.rdf.NAMESPACE)

TEXT = """
TAXONOMY:
  speed: float velocity
  rainfall_rate: float precipitation_rate
  rain_intensity:
    no_rain: {rainfall_rate: "< 0.1 mm/h"}
    light_rain: {rainfall_rate: "[0.1 .. 2.5) mm/h"}
    heavy_rain: {rainfall_rate: ">= 2.5 mm/h"}
  road: [urban, rural, highway]
  lanes: integer
  gap: float length
  night: boolean
ODD:
  urban_odd:
    TITLE: Urban "slow" roads
    METADATA: {version: "2.1.0"}
    INCLUDE_AND:
      slow: true
      road: [urban, rural]
      lanes: 2
    EXCLUDE_OR:
      rain_intensity: heavy_rain
      night: true
      quiet: false
MODULES:
  slow:
    LABELS: [quiet]
    INCLUDE_OR:
      speed: "[0 .. 50) km/h"
      gap: unknown
  close:
    ACTIVE: false
    INCLUDE_AND:
      gap: "< 10 m"
"""


def _odd() -> openodd.OddDefinition:
    return openodd.load_openodd(TEXT, name="urban")


def _graph(text: str) -> "rdflib.Graph":
    g = rdflib.Graph()
    g.parse(data=text, format="turtle")
    return g


def test_it_parses_and_names_every_module_and_attribute() -> None:
    odd = _odd()
    g = _graph(odd.to_turtle())
    the_odd = rdflib.URIRef("urn:openodd:urban:odd")
    assert (the_odd, rdflib.RDF.type, ODD.Odd) in g
    modules = {str(g.value(m, ODD.name)) for m in g.objects(the_odd, ODD.module)}
    assert modules == {m.name for m in odd.modules}
    roots = {str(g.value(m, ODD.name)) for m in g.objects(the_odd, ODD.root)}
    assert roots == set(odd.roots) == {"urban_odd"}
    paths = {str(g.value(a, ODD.path)) for a in g.subjects(rdflib.RDF.type, ODD.Attribute)}
    assert paths == {a.name for a in odd.attributes}


def test_conditions_say_what_the_odd_does() -> None:
    g = _graph(_odd().to_turtle())
    q = """
    PREFIX odd: <%s>
    PREFIX owl: <http://www.w3.org/2002/07/owl#>
    PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
    SELECT ?low ?high ?unit WHERE {
      ?m odd:name "slow" ; odd:include ?s .
      ?s a odd:AnyOf ; odd:condition ?c .
      ?c a odd:InRange ; odd:attribute/odd:path "speed" ; odd:unit ?unit ;
         odd:range/owl:withRestrictions ?list .
      ?list rdf:rest*/rdf:first [ xsd:minInclusive ?low ] .
      ?list rdf:rest*/rdf:first [ xsd:maxExclusive ?high ] .
    }""" % openodd.rdf.NAMESPACE
    rows = list(g.query(q))
    assert [(float(lo), float(hi), str(u)) for lo, hi, u in rows] == [(0.0, 50.0, "km/h")]

    # gap: unknown
    assert list(g.query(
        "PREFIX odd: <%s> ASK { [] a odd:Unknown ; odd:attribute/odd:path \"gap\" }" % openodd.rdf.NAMESPACE
    ))[0]

    # road: [urban, rural] names the literals; lanes: 2 a number.
    values = {
        str(g.value(v, rdflib.RDFS.label))
        for c in g.subjects(rdflib.RDF.type, ODD.InSet)
        for v in g.objects(c, ODD.value)
    }
    assert {"urban", "rural"} <= values
    equals = [
        g.value(c, ODD.value).toPython()
        for c in g.subjects(rdflib.RDF.type, ODD.Equals)
        if str(g.value(g.value(c, ODD.attribute), ODD.path)) == "lanes"
    ]
    assert equals == [2]


def test_module_and_label_references() -> None:
    g = _graph(_odd().to_turtle())
    refs = {
        (str(g.value(g.value(c, ODD.refersTo), ODD.name)), g.value(c, ODD.holds).toPython())
        for c in g.subjects(rdflib.RDF.type, ODD.Holds)
    }
    assert refs == {("slow", True), ("quiet", False)}
    label = rdflib.URIRef("urn:openodd:urban:label:quiet")
    assert (label, rdflib.RDF.type, ODD.Label) in g
    slow = rdflib.URIRef("urn:openodd:urban:module:slow")
    assert (slow, ODD.label, label) in g
    close = rdflib.URIRef("urn:openodd:urban:module:close")
    assert g.value(close, ODD.active).toPython() is False
    urban = rdflib.URIRef("urn:openodd:urban:module:urban_odd")
    assert (urban, rdflib.RDF.type, ODD.RootModule) in g
    assert str(g.value(urban, rdflib.RDFS.label)) == 'Urban "slow" roads'
    assert '"2.1.0"' in str(g.value(urban, ODD.metadata))


def test_a_derived_categorical_keeps_its_definitions_unmeasured() -> None:
    # Nothing measures the rainfall rate, and still the literals say what they mean.
    g = _graph(_odd().to_turtle())
    heavy = rdflib.URIRef("urn:openodd:urban:value:rain_intensity.heavy_rain")
    assert (heavy, rdflib.RDF.type, ODD.Literal) in g
    definition = g.value(heavy, ODD.definedWhen)
    assert definition is not None
    q = """
    PREFIX odd: <%s>
    ASK { ?d (odd:condition)* ?c . ?c a odd:InRange ; odd:attribute/odd:path "rainfall_rate" ; odd:unit "mm/h" }
    """ % openodd.rdf.NAMESPACE
    assert list(g.query(q, initBindings={"d": definition}))[0]
    attr = rdflib.URIRef("urn:openodd:urban:attribute:rain_intensity")
    assert g.value(attr, ODD.kind) == ODD.DerivedConcept
    assert g.value(attr, ODD.definedBy) == rdflib.URIRef("urn:openodd:urban:attribute:rainfall_rate")


def test_referenced_only_and_base() -> None:
    odd = _odd()
    g = _graph(odd.to_turtle(base="https://example.org/odd/", referenced_only=True))
    paths = {str(g.value(a, ODD.path)) for a in g.subjects(rdflib.RDF.type, ODD.Attribute)}
    # rainfall_rate: what rain_intensity is defined by.
    assert paths == {"speed", "gap", "road", "lanes", "rain_intensity", "rainfall_rate", "night"}
    assert (rdflib.URIRef("https://example.org/odd/odd"), rdflib.RDF.type, ODD.Odd) in g


def test_it_is_deterministic() -> None:
    assert _odd().to_turtle() == _odd().to_turtle()


def test_the_bundled_default_odd_with_its_backend() -> None:
    names = ["junction_type", "lanelet_location", "road_type", "drivable_area_type", "speed_limit_kph", "lane_count",
             "rainfall_rate_mm_h", "fog_visibility_range_m", "time_of_day", "ego_speed_kph",
             "nearby_vehicle_count", "pedestrian_nearby", "wind_speed_kmh", "cloud_cover",
             "road_surface_condition"]
    units = {"speed_limit_kph": "km/h", "ego_speed_kph": "km/h", "rainfall_rate_mm_h": "mm/h",
             "fog_visibility_range_m": "m", "wind_speed_kmh": "km/h"}
    backend = Backend(probes={n: ((lambda c, n=n: c.get(n)), units.get(n, "")) for n in names})
    odd = openodd.bundled_odd(backend=backend)
    g = _graph(odd.to_turtle())
    measured = {
        str(g.value(a, ODD.path))
        for a in g.subjects(rdflib.RDF.type, ODD.Attribute)
        if g.value(a, ODD.measured).toPython()
    }
    assert "ego_vehicle.ego_vehicle.velocity" in measured
    speed = rdflib.URIRef("urn:openodd:default:attribute:ego_vehicle.ego_vehicle.velocity")
    assert str(g.value(speed, ODD.unit)) == "km/h"


def test_the_vocabulary_declares_every_term_an_odd_uses() -> None:
    vocab = _graph(openodd.rdf.VOCABULARY)
    declared = set(vocab.subjects())
    g = _graph(_odd().to_turtle())
    used = {t for triple in g for t in triple if isinstance(t, rdflib.URIRef) and str(t).startswith(str(ODD))}
    assert used and used <= declared, sorted(used - declared)


def test_the_command(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    src = tmp_path / "urban.yaml"
    src.write_text(TEXT)
    out = tmp_path / "urban.ttl"
    assert openodd.rdf.main([str(src), "-o", str(out), "--referenced-only"]) == 0
    assert out.read_text() == openodd.load_odd_file(src).to_turtle(referenced_only=True)
    assert openodd.rdf.main(["--vocabulary"]) == 0
    assert capsys.readouterr().out == openodd.rdf.VOCABULARY


def test_the_command_points_a_binding_file_to_its_backend(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    binding = Path(openodd.__file__).parent / "odds/default/default.binding.yaml"
    assert openodd.rdf.main([str(binding)]) == 1
    assert "--backend" in capsys.readouterr().err

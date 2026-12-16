# An ODD as RDF

ASAM OpenODD 1.0 writes an ODD in YAML and defines no RDF form. A scenario ontology,
a requirements graph or an OWL reasoner works on RDF, though, and asks things only the
ODD can answer: which vehicle categories it allows, what range of speeds, under which
weather. `OddDefinition.to_turtle()` and `openodd-ttl` write a loaded ODD as RDF in
Turtle, in a small vocabulary of this library's own, so such a graph can read the ODD
next to its own triples and query it with SPARQL.

What is written is the ODD **as read**: its taxonomy's concepts resolved to attribute
paths, numbers converted to the unit they are judged in, a derived categorical's
literals with the conditions defining them. It is a view for other tools, not another
way to write an ODD: nothing reads it back.

```python
import openodd

odd = openodd.load_openodd(openodd.GitSource(TAXONOMY, REV, "taxonomy_openodd.yaml"), "odd.yaml")
text = odd.to_turtle()                      # every attribute the taxonomy declares
text = odd.to_turtle(referenced_only=True)  # only those the modules test
text = odd.to_turtle(base="https://example.org/odd/urban/")
openodd.rdf.VOCABULARY                      # the vocabulary, in Turtle
```

```bash
openodd-ttl odd.yaml -o odd.ttl
openodd-ttl --git https://github.com/tier4/taxonomy <commit> taxonomy_openodd.yaml odd.yaml --referenced-only
openodd-ttl my.binding.yaml --backend my_app.odd:BACKEND   # a binding names its backend's probes
openodd-ttl --vocabulary
```

## The vocabulary

Namespace `https://github.com/hakuturu583/openodd_py/ns/odd#` (`odd:`), in
`src/odd.ttl` (`openodd-ttl --vocabulary`). Every term an exported ODD uses is
declared there, with a comment.

| Term | What |
| --- | --- |
| `odd:Odd` | The ODD: `odd:name`, `odd:root` (its root modules), `odd:module`, `odd:attribute`. |
| `odd:Module` (`odd:RootModule`, `odd:Situation`) | A module: `odd:name`, `rdfs:label` (its `TITLE`), `odd:active`, `odd:label`, `odd:include`, `odd:exclude`, `odd:metadata` (its `METADATA` as `rdf:JSON`). |
| `odd:Label` | A label modules declare (`LABELS`). |
| `odd:Attribute` | A measurable concept, by its path: `odd:path`, `odd:kind` (`odd:NumberConcept`, `odd:BooleanConcept`, `odd:CategoricalConcept`, `odd:DerivedConcept`, `odd:OtherConcept`), `odd:primitive`, `odd:unitType`, `odd:unit`, `odd:measured`, `odd:definedBy`, `odd:literal`. |
| `odd:Literal` | A categorical's literal: `rdfs:label`, `odd:ofAttribute`, and for a derived categorical `odd:definedWhen` (the condition under which it is that literal). |
| `odd:AllOf`, `odd:AnyOf` | A section (`*_AND`, `*_OR`) or a group: `odd:condition`. |
| `odd:InSet` | `odd:attribute`'s value is one of `odd:value` (literals). |
| `odd:InRange` | `odd:attribute`'s value lies in `odd:range`, in `odd:unit`. |
| `odd:Equals` | `odd:attribute`'s value is `odd:value` (a literal, number or boolean). |
| `odd:Unknown` | OpenODD's `x: unknown`: `odd:attribute`'s value is missing. |
| `odd:Holds` | The module or label `odd:refersTo` holds (`odd:holds true`) or does not (`false`). |

A range is an OWL datatype restriction on `xsd:decimal`, as an ontology writes a value
range; an unbounded side has no restriction:

```turtle
[ a odd:InRange ;
  odd:attribute odda:ego_vehicle.ego_vehicle.velocity ;
  odd:range [ a rdfs:Datatype ; owl:onDatatype xsd:decimal ;
              owl:withRestrictions ( [ xsd:minInclusive 20.0 ] [ xsd:maxInclusive 40.0 ] ) ] ;
  odd:unit "km/h" ]
```

`odd:unit` is the unit the ODD judges the attribute's numbers in: its probe's when a
binding gives one, else the unit its conditions were written in.

## IRIs

Everything the ODD names gets an IRI under one base -- `urn:openodd:<name>:` unless
`base` says otherwise -- so another graph can say what it is (`owl:sameAs` a taxonomy's
concept, say):

| | IRI | Prefix |
| --- | --- | --- |
| The ODD | `<base>odd` | |
| A module | `<base>module:<name>` | `oddm:` |
| An attribute | `<base>attribute:<path>` | `odda:` |
| A literal | `<base>value:<path>.<literal>` | `oddv:` |
| A label | `<base>label:<name>` | `oddl:` |

A name that is not a plain Turtle local name is written as a full IRI, percent-encoded.
Conditions are blank nodes. The output is deterministic: attributes and modules in the
ODD's order, a set's literals sorted.

## Querying it

The vehicle categories an ODD's root modules include:

```sparql
PREFIX odd: <https://github.com/hakuturu583/openodd_py/ns/odd#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
SELECT ?category WHERE {
  ?odd a odd:Odd ; odd:root/odd:include ?s .
  ?s odd:condition ?c .
  ?c a odd:InSet ; odd:attribute/odd:path ?path ; odd:value/rdfs:label ?category .
  FILTER(STRENDS(?path, ".vehicle_category"))
}
```

What this does not settle: OpenODD's three-valued semantics (a missing value does not by
itself put a situation outside the ODD) live in `odd:Unknown` and in the reader; a
consumer that judges situations should judge them with `OddDefinition.evaluate`, which
the export describes but does not replace.

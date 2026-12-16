//! An ODD as RDF, written in Turtle.
//!
//! What a loaded ODD says -- its attributes (the taxonomy's measurable
//! concepts, their kinds, units and literals) and its modules (their include
//! and exclude sections, each condition on an attribute, a module or a label)
//! -- as triples a reasoner or a SPARQL query can read next to other
//! ontologies. The vocabulary ([`VOCABULARY`], namespace [`NS`]) is this
//! crate's own: OpenODD 1.0 defines none.
//!
//! * The ODD, every module, attribute, categorical literal and label get an IRI
//!   under one base (by default `urn:openodd:<name>:`), so another graph can
//!   say what they are (`owl:sameAs` a taxonomy's concept, say).
//! * A condition is a blank node typed by what it tests: `odd:InSet` (the
//!   literals or numbers allowed), `odd:InRange` (an OWL datatype restriction
//!   on `xsd:decimal`, with the unit its numbers are in), `odd:Equals`,
//!   `odd:Unknown` (OpenODD's `x: unknown`), `odd:AllOf` / `odd:AnyOf`
//!   (groups), and `odd:Holds` (a module or a label holds, or not).
//! * A derived categorical's literals carry the condition defining each
//!   (`odd:definedWhen`).
//!
//! The output is deterministic: attributes and modules in the ODD's order,
//! sets sorted.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::model::{Attribute, ConceptKind, Condition, Module, Odd, Predicate, Probe, Section};
use crate::value::Value;

/// The namespace of the vocabulary.
pub const NS: &str = "https://github.com/hakuturu583/openodd_py/ns/odd#";

/// The vocabulary itself (classes and properties, with comments), in Turtle.
pub const VOCABULARY: &str = include_str!("odd.ttl");

/// How to write an ODD as Turtle.
#[derive(Debug, Clone, Default)]
pub struct TurtleOptions {
    /// The IRI every IRI the ODD gets starts with; `None`:
    /// `urn:openodd:<the ODD's name>:`.
    pub base: Option<String>,
    /// Only the attributes a module's condition (or a derived attribute's
    /// definition) tests, not every concept the taxonomy declares.
    pub referenced_only: bool,
}

/// *odd* as Turtle.
pub fn to_turtle(odd: &Odd, options: &TurtleOptions) -> String {
    Writer::new(odd, options).write()
}

struct Writer<'a> {
    odd: &'a Odd,
    base: String,
    referenced_only: bool,
    out: String,
}

impl<'a> Writer<'a> {
    fn new(odd: &'a Odd, options: &TurtleOptions) -> Self {
        let base = options
            .base
            .clone()
            .unwrap_or_else(|| format!("urn:openodd:{}:", iri_escape(&odd.name)));
        Writer {
            odd,
            base,
            referenced_only: options.referenced_only,
            out: String::new(),
        }
    }

    fn write(mut self) -> String {
        let odd = self.odd;
        let attributes: Vec<&Attribute> = if self.referenced_only {
            let used = referenced(odd);
            odd.attributes
                .iter()
                .filter(|a| used.contains(a.name.as_str()))
                .collect()
        } else {
            odd.attributes.iter().collect()
        };
        let labels: BTreeSet<&str> = odd
            .modules
            .iter()
            .flat_map(|m| m.labels.iter().map(String::as_str))
            .collect();

        let b = self.base.clone();
        let _ = writeln!(self.out, "@prefix odd:  <{NS}> .");
        let _ = writeln!(
            self.out,
            "@prefix rdf:  <http://www.w3.org/1999/02/22-rdf-syntax-ns#> ."
        );
        let _ = writeln!(
            self.out,
            "@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> ."
        );
        let _ = writeln!(self.out, "@prefix owl:  <http://www.w3.org/2002/07/owl#> .");
        let _ = writeln!(
            self.out,
            "@prefix xsd:  <http://www.w3.org/2001/XMLSchema#> ."
        );
        let _ = writeln!(self.out, "@prefix oddm: <{b}module:> .");
        let _ = writeln!(self.out, "@prefix odda: <{b}attribute:> .");
        let _ = writeln!(self.out, "@prefix oddv: <{b}value:> .");
        let _ = writeln!(self.out, "@prefix oddl: <{b}label:> .");
        self.out.push('\n');

        // The ODD.
        let mut props = vec![
            ("a".to_string(), vec!["odd:Odd".to_string()]),
            ("odd:name".into(), vec![string(&odd.name)]),
        ];
        if !odd.text.is_empty() {
            props.push(("rdfs:label".into(), vec![string(&odd.text)]));
        }
        props.push((
            "odd:root".into(),
            odd.roots.iter().map(|r| self.module(r)).collect(),
        ));
        props.push((
            "odd:module".into(),
            odd.modules.iter().map(|m| self.module(&m.name)).collect(),
        ));
        props.push((
            "odd:attribute".into(),
            attributes.iter().map(|a| self.attribute(&a.name)).collect(),
        ));
        self.subject(&format!("<{b}odd>"), &props);

        self.out.push_str(
            "\n# ---------------------------------------------------------------- modules\n",
        );
        for m in &odd.modules {
            self.write_module(m);
        }
        if !labels.is_empty() {
            self.out.push_str(
                "\n# ---------------------------------------------------------------- labels\n",
            );
            for l in &labels {
                let props = vec![
                    ("a".to_string(), vec!["odd:Label".to_string()]),
                    ("odd:name".into(), vec![string(l)]),
                ];
                let s = self.label(l);
                self.subject(&s, &props);
            }
        }
        self.out.push_str(
            "\n# ---------------------------------------------------------------- attributes\n",
        );
        for a in attributes {
            self.write_attribute(a);
        }
        self.out
    }

    // -- IRIs -------------------------------------------------------------------

    fn module(&self, name: &str) -> String {
        name_in("oddm", &format!("{}module:", self.base), name)
    }
    fn attribute(&self, name: &str) -> String {
        name_in("odda", &format!("{}attribute:", self.base), name)
    }
    fn value(&self, attribute: &str, literal: &str) -> String {
        name_in(
            "oddv",
            &format!("{}value:", self.base),
            &format!("{attribute}.{literal}"),
        )
    }
    fn label(&self, name: &str) -> String {
        name_in("oddl", &format!("{}label:", self.base), name)
    }

    // -- subjects ---------------------------------------------------------------

    fn subject(&mut self, iri: &str, props: &[(String, Vec<String>)]) {
        let props: Vec<&(String, Vec<String>)> =
            props.iter().filter(|(_, v)| !v.is_empty()).collect();
        self.out.push_str(iri);
        for (i, (p, objects)) in props.iter().enumerate() {
            self.out.push_str(if i == 0 { " " } else { " ;\n    " });
            let _ = write!(self.out, "{p} {}", objects.join(", "));
        }
        self.out.push_str(" .\n");
    }

    fn write_module(&mut self, m: &Module) {
        let mut types = vec!["odd:Module".to_string()];
        if self.odd.roots.contains(&m.name) {
            types.push("odd:RootModule".into());
        }
        if m.situation() {
            types.push("odd:Situation".into());
        }
        let mut props = vec![
            ("a".to_string(), types),
            ("odd:name".into(), vec![string(&m.name)]),
        ];
        if !m.text.is_empty() {
            props.push(("rdfs:label".into(), vec![string(&m.text)]));
        }
        props.push(("odd:active".into(), vec![m.active.to_string()]));
        props.push((
            "odd:label".into(),
            m.labels.iter().map(|l| self.label(l)).collect(),
        ));
        if let Some(s) = &m.include {
            props.push(("odd:include".into(), vec![self.section(s, 1)]));
        }
        if let Some(s) = &m.exclude {
            props.push(("odd:exclude".into(), vec![self.section(s, 1)]));
        }
        if !m.metadata.is_empty() {
            let json = serde_json::to_string(&m.metadata).expect("JSON");
            props.push((
                "odd:metadata".into(),
                vec![format!("{}^^rdf:JSON", string(&json))],
            ));
        }
        let iri = self.module(&m.name);
        self.subject(&iri, &props);
    }

    fn write_attribute(&mut self, a: &Attribute) {
        let mut props = vec![
            ("a".to_string(), vec!["odd:Attribute".to_string()]),
            ("odd:path".into(), vec![string(&a.name)]),
        ];
        if !a.text.is_empty() {
            props.push(("rdfs:comment".into(), vec![string(&a.text)]));
        }
        let kind = match &a.concept {
            ConceptKind::Number {
                primitive,
                unit_type,
            } => {
                if !primitive.is_empty() {
                    props.push(("odd:primitive".into(), vec![string(primitive)]));
                }
                if !unit_type.is_empty() {
                    props.push(("odd:unitType".into(), vec![string(unit_type)]));
                }
                "odd:NumberConcept"
            }
            ConceptKind::Boolean => "odd:BooleanConcept",
            ConceptKind::Categorical => "odd:CategoricalConcept",
            ConceptKind::Derived => "odd:DerivedConcept",
            ConceptKind::Other => "odd:OtherConcept",
        };
        props.push(("odd:kind".into(), vec![kind.into()]));
        let unit = number_unit(a);
        if !unit.is_empty() {
            props.push(("odd:unit".into(), vec![string(unit)]));
        }
        props.push((
            "odd:measured".into(),
            vec![(a.probe != Probe::Missing).to_string()],
        ));
        props.push((
            "odd:definedBy".into(),
            a.defined_by.iter().map(|d| self.attribute(d)).collect(),
        ));
        props.push((
            "odd:literal".into(),
            a.literals.iter().map(|l| self.value(&a.name, l)).collect(),
        ));
        let iri = self.attribute(&a.name);
        self.subject(&iri, &props);

        let definitions: &[(String, Condition)] = match &a.probe {
            Probe::Derived(defs) => defs,
            _ => &a.definitions,
        };
        for l in &a.literals {
            let mut props = vec![
                ("a".to_string(), vec!["odd:Literal".to_string()]),
                ("rdfs:label".into(), vec![string(l)]),
                ("odd:ofAttribute".into(), vec![iri.clone()]),
            ];
            if let Some((_, c)) = definitions.iter().find(|(name, _)| name == l) {
                props.push(("odd:definedWhen".into(), vec![self.condition(c, 1)]));
            }
            let s = self.value(&a.name, l);
            self.subject(&s, &props);
        }
    }

    // -- conditions -------------------------------------------------------------

    fn section(&self, s: &Section, depth: usize) -> String {
        let kind = if s.all { "odd:AllOf" } else { "odd:AnyOf" };
        let children: Vec<String> = s
            .conditions
            .iter()
            .map(|c| self.condition(c, depth + 1))
            .collect();
        blank(
            depth,
            &[("a", vec![kind.to_string()]), ("odd:condition", children)],
        )
    }

    fn condition(&self, c: &Condition, depth: usize) -> String {
        match c {
            Condition::Leaf {
                attribute,
                predicate,
            } => {
                let attr = self.attribute(attribute);
                let unit = self
                    .odd
                    .attributes
                    .iter()
                    .find(|a| &a.name == attribute)
                    .map(number_unit)
                    .unwrap_or("");
                match predicate {
                    Predicate::InSet { labels, numbers } => {
                        let mut values: Vec<String> =
                            labels.iter().map(|l| self.value(attribute, l)).collect();
                        let mut nums = numbers.clone();
                        nums.sort_by(f64::total_cmp);
                        values.extend(nums.iter().map(|x| number(*x)));
                        let mut props = vec![
                            ("a", vec!["odd:InSet".to_string()]),
                            ("odd:attribute", vec![attr]),
                            ("odd:value", values),
                        ];
                        if !numbers.is_empty() && !unit.is_empty() {
                            props.push(("odd:unit", vec![string(unit)]));
                        }
                        blank(depth, &props)
                    }
                    Predicate::Interval {
                        low,
                        high,
                        include_low,
                        include_high,
                    } => {
                        let mut restrictions = Vec::new();
                        if low.is_finite() {
                            let p = if *include_low {
                                "xsd:minInclusive"
                            } else {
                                "xsd:minExclusive"
                            };
                            restrictions.push(format!("[ {p} {} ]", number(*low)));
                        }
                        if high.is_finite() {
                            let p = if *include_high {
                                "xsd:maxInclusive"
                            } else {
                                "xsd:maxExclusive"
                            };
                            restrictions.push(format!("[ {p} {} ]", number(*high)));
                        }
                        let range = format!(
                            "[ a rdfs:Datatype ; owl:onDatatype xsd:decimal ; owl:withRestrictions ( {} ) ]",
                            restrictions.join(" ")
                        );
                        let mut props = vec![
                            ("a", vec!["odd:InRange".to_string()]),
                            ("odd:attribute", vec![attr]),
                            ("odd:range", vec![range]),
                        ];
                        if !unit.is_empty() {
                            props.push(("odd:unit", vec![string(unit)]));
                        }
                        blank(depth, &props)
                    }
                    Predicate::Equal(v) => {
                        let value = match v {
                            Value::Str(s) => self.value(attribute, s),
                            other => value_literal(other),
                        };
                        let mut props = vec![
                            ("a", vec!["odd:Equals".to_string()]),
                            ("odd:attribute", vec![attr]),
                            ("odd:value", vec![value]),
                        ];
                        if v.number().is_some() && !unit.is_empty() {
                            props.push(("odd:unit", vec![string(unit)]));
                        }
                        blank(depth, &props)
                    }
                }
            }
            Condition::Missing { attribute } => blank(
                depth,
                &[
                    ("a", vec!["odd:Unknown".to_string()]),
                    ("odd:attribute", vec![self.attribute(attribute)]),
                ],
            ),
            Condition::Group { all, children } => {
                let kind = if *all { "odd:AllOf" } else { "odd:AnyOf" };
                let children: Vec<String> = children
                    .iter()
                    .map(|c| self.condition(c, depth + 1))
                    .collect();
                blank(
                    depth,
                    &[("a", vec![kind.to_string()]), ("odd:condition", children)],
                )
            }
            Condition::ModuleRef { name, holds } => {
                let target = if self.odd.modules.iter().any(|m| &m.name == name) {
                    self.module(name)
                } else {
                    self.label(name)
                };
                blank(
                    depth,
                    &[
                        ("a", vec!["odd:Holds".to_string()]),
                        ("odd:refersTo", vec![target]),
                        ("odd:holds", vec![holds.to_string()]),
                    ],
                )
            }
        }
    }
}

/// The attributes a module's condition or a derived attribute's definition tests.
fn referenced(odd: &Odd) -> BTreeSet<&str> {
    fn walk<'c>(c: &'c Condition, out: &mut BTreeSet<&'c str>) {
        match c {
            Condition::Leaf { attribute, .. } | Condition::Missing { attribute } => {
                out.insert(attribute);
            }
            Condition::Group { children, .. } => children.iter().for_each(|c| walk(c, out)),
            Condition::ModuleRef { .. } => {}
        }
    }
    let mut out = BTreeSet::new();
    for m in &odd.modules {
        for s in m.include.iter().chain(m.exclude.iter()) {
            s.conditions.iter().for_each(|c| walk(c, &mut out));
        }
    }
    // A derived attribute brings the concepts its literals are defined by.
    let mut changed = true;
    while changed {
        changed = false;
        for a in &odd.attributes {
            if !out.contains(a.name.as_str()) {
                continue;
            }
            let defs = match &a.probe {
                Probe::Derived(defs) => defs,
                _ => &a.definitions,
            };
            {
                for (_, c) in defs {
                    let before = out.len();
                    walk(c, &mut out);
                    changed |= out.len() != before;
                }
            }
            for d in &a.defined_by {
                changed |= out.insert(d.as_str());
            }
        }
    }
    out
}

/// The unit an attribute's numbers are in: its probe's, else the one its
/// conditions were written in.
fn number_unit(a: &Attribute) -> &str {
    if a.unit.is_empty() {
        &a.written_unit
    } else {
        &a.unit
    }
}

/// A blank node: `[ p o ; ... ]`, indented for *depth*.
fn blank(depth: usize, props: &[(&str, Vec<String>)]) -> String {
    let pad = "    ".repeat(depth + 1);
    let close = "    ".repeat(depth);
    let body: Vec<String> = props
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(p, v)| format!("{p} {}", v.join(", ")))
        .collect();
    format!("[\n{pad}{}\n{close}]", body.join(&format!(" ;\n{pad}")))
}

/// `prefix:name` when *name* is a valid Turtle local name, else the full IRI.
fn name_in(prefix: &str, namespace: &str, name: &str) -> String {
    if is_local_name(name) {
        format!("{prefix}:{name}")
    } else {
        format!("<{namespace}{}>", iri_escape(name))
    }
}

/// Whether *name* can be written after a prefix as it is (a conservative
/// subset of Turtle's PN_LOCAL).
fn is_local_name(name: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.';
    !name.is_empty()
        && name.chars().all(ok)
        && !name.starts_with(['.', '-'])
        && !name.ends_with('.')
}

/// *s* with what an IRI may not hold percent-encoded.
fn iri_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || "-._~:/@!$&'()*+,;=".contains(c) {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// A Turtle string literal.
fn string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A number as a Turtle literal: a decimal (`20.0`).
fn number(x: f64) -> String {
    if !x.is_finite() {
        let s = if x.is_nan() {
            "NaN"
        } else if x > 0.0 {
            "INF"
        } else {
            "-INF"
        };
        return format!("\"{s}\"^^xsd:double");
    }
    // Rust writes a float with no exponent, as the shortest decimal that reads back to it.
    let s = format!("{x}");
    if s.contains('.') {
        s
    } else {
        format!("{s}.0")
    }
}

fn value_literal(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(x) => number(*x),
        Value::Str(s) => string(s),
        other => string(&other.label()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_decimals() {
        assert_eq!(number(20.0), "20.0");
        assert_eq!(number(1.5), "1.5");
        assert_eq!(number(-3.0), "-3.0");
        assert_eq!(number(1e-7), "0.0000001");
        assert_eq!(number(f64::INFINITY), "\"INF\"^^xsd:double");
    }

    #[test]
    fn names_that_are_not_local_names_become_iris() {
        assert_eq!(name_in("p", "urn:x:", "a.b_c"), "p:a.b_c");
        assert_eq!(name_in("p", "urn:x:", "a b"), "<urn:x:a%20b>");
        assert_eq!(name_in("p", "urn:x:", "a."), "<urn:x:a.>");
        assert_eq!(name_in("p", "urn:x:", "雨"), "<urn:x:%E9%9B%A8>");
    }

    #[test]
    fn strings_are_escaped() {
        assert_eq!(string("a \"b\"\n\\"), "\"a \\\"b\\\"\\n\\\\\"");
    }
}

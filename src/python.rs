//! The Python extension `openodd._core`.
//!
//! Thin: the Python package (`python/openodd`) holds the probes -- Python
//! callables -- and hands this module plain values. Structured results that
//! Python only reads (definitions, manifests) cross as JSON text.

use std::collections::HashMap;
use std::path::PathBuf;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList};

use crate::error::Error;
use crate::items::{Buckets, CoverGroup, CoverItem as CoreItem, Criteria};
use crate::loader::{self, Loaded, Options, Resolver, Source};
use crate::model::{
    self, Attribute as CoreAttribute, Condition as CoreCondition, Module as CoreModule, Predicate,
    Probe, Section, Truth,
};
use crate::sources::GitSource;
use crate::transmission::Transmission;
use crate::value::Value;
use crate::yaml::{parse_all, Node};

pyo3::create_exception!(
    _core,
    OpenOddError,
    PyValueError,
    "An OpenODD document this reader cannot make an ODD of."
);
pyo3::create_exception!(
    _core,
    UnitError,
    PyValueError,
    "A unit that is unknown, or that cannot be converted."
);
pyo3::create_exception!(
    _core,
    GitSourceError,
    PyValueError,
    "A git source could not be fetched."
);

fn err(e: Error) -> PyErr {
    match e {
        Error::OpenOdd(m) => OpenOddError::new_err(m),
        Error::Unit(m) => UnitError::new_err(m),
        Error::GitSource(m) => GitSourceError::new_err(m),
        Error::Value(m) | Error::Io(m) => PyValueError::new_err(m),
    }
}

/// An attribute whose value is open: present, but could be anything.
#[pyclass(frozen, module = "openodd._core")]
struct Undecided;

#[pymethods]
impl Undecided {
    fn __repr__(&self) -> &'static str {
        "UNDECIDED"
    }
    fn __reduce__(&self) -> &'static str {
        "UNDECIDED"
    }
}

fn to_value(obj: &Bound<'_, PyAny>) -> PyResult<Value> {
    if obj.is_none() {
        return Ok(Value::Missing);
    }
    if obj.is_instance_of::<Undecided>() {
        return Ok(Value::Open);
    }
    if let Ok(b) = obj.downcast::<pyo3::types::PyBool>() {
        return Ok(Value::Bool(b.is_true()));
    }
    if obj.is_instance_of::<pyo3::types::PyInt>() {
        return Ok(match obj.extract::<i64>() {
            Ok(i) => Value::Int(i),
            Err(_) => Value::Float(obj.extract::<f64>()?),
        });
    }
    if obj.is_instance_of::<pyo3::types::PyFloat>() {
        return Ok(Value::Float(obj.extract::<f64>()?));
    }
    Ok(Value::Str(obj.str()?.to_string()))
}

static UNDECIDED: pyo3::sync::GILOnceCell<Py<Undecided>> = pyo3::sync::GILOnceCell::new();

fn undecided(py: Python<'_>) -> PyResult<PyObject> {
    Ok(UNDECIDED
        .get_or_try_init(py, || Py::new(py, Undecided))?
        .clone_ref(py)
        .into_any())
}

fn from_value(py: Python<'_>, v: &Value) -> PyResult<PyObject> {
    Ok(match v {
        Value::Missing => py.None(),
        Value::Bool(b) => b.into_pyobject(py)?.to_owned().into_any().unbind(),
        Value::Int(i) => i.into_pyobject(py)?.into_any().unbind(),
        Value::Float(x) => x.into_pyobject(py)?.into_any().unbind(),
        Value::Str(s) => s.into_pyobject(py)?.into_any().unbind(),
        Value::Open => undecided(py)?,
        // A bucket stands for every value in it: not a value a probe could read.
        Value::Bucket(i) => ("bucket", *i).into_pyobject(py)?.into_any().unbind(),
    })
}

/// A dict of attribute values, into any map (insertion order kept by an
/// `IndexMap`).
fn to_values<M: FromIterator<(String, Value)>>(values: &Bound<'_, PyDict>) -> PyResult<M> {
    values
        .iter()
        .map(|(k, v)| Ok((k.str()?.to_string(), to_value(&v)?)))
        .collect()
}

fn truth_obj(py: Python<'_>, t: Truth) -> PyResult<PyObject> {
    truth(py, t)
}

fn truth(py: Python<'_>, t: Truth) -> PyResult<PyObject> {
    Ok(match t {
        Truth::True => true.into_pyobject(py)?.to_owned().into_any().unbind(),
        Truth::False => false.into_pyobject(py)?.to_owned().into_any().unbind(),
        Truth::Unknown => py.None(),
        Truth::Inactive => "inactive".into_pyobject(py)?.into_any().unbind(),
    })
}

// ---------------------------------------------------------------------------
// Cover items
// ---------------------------------------------------------------------------

/// The buckets of a cover item.
#[pyclass(frozen, module = "openodd._core")]
#[derive(Clone)]
struct Bucketing {
    inner: CoreItem,
}

#[pymethods]
impl Bucketing {
    /// Buckets for `values` (one each), `buckets` (edges) or `range` + `every`.
    #[new]
    #[pyo3(signature = (name, *, values=None, buckets=None, range=None, every=None, event="end", target=1.0, cover_by="hits", min_stay=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        name: &str,
        values: Option<Vec<Bound<'_, PyAny>>>,
        buckets: Option<Vec<f64>>,
        range: Option<(f64, f64)>,
        every: Option<f64>,
        event: &str,
        target: f64,
        cover_by: &str,
        min_stay: Option<f64>,
    ) -> PyResult<Self> {
        let mut given = Vec::new();
        if values.is_some() {
            given.push("values");
        }
        if buckets.is_some() {
            given.push("buckets");
        }
        if range.is_some() {
            given.push("range");
        }
        if given.len() != 1 {
            return Err(PyValueError::new_err(format!(
                "cover({name}): give exactly one of values, buckets or range (with every); got {}",
                if given.is_empty() {
                    "none".to_string()
                } else {
                    format!("{given:?}").replace('"', "'")
                }
            )));
        }
        if every.is_some() && range.is_none() {
            return Err(PyValueError::new_err(format!(
                "cover({name}): every needs a range"
            )));
        }
        let b = if let Some(values) = values {
            Buckets::Values(values.iter().map(to_value).collect::<PyResult<_>>()?)
        } else if let Some(edges) = buckets {
            Buckets::Edges(edges)
        } else {
            let (low, high) = range.unwrap();
            let every = every.ok_or_else(|| {
                PyValueError::new_err(format!("cover({name}): range needs every"))
            })?;
            Buckets::Range { low, high, every }
        };
        let criteria = Criteria {
            target,
            cover_by: cover_by.into(),
            min_stay,
        };
        let inner = CoreItem::new(name, b, event, CoverGroup::Scenario, criteria).map_err(err)?;
        Ok(Bucketing { inner })
    }

    #[getter]
    fn labels(&self) -> Vec<String> {
        self.inner.labels.clone()
    }
    #[getter]
    fn edges(&self) -> Vec<f64> {
        self.inner.edges.clone()
    }
    #[getter]
    fn values(&self, py: Python<'_>) -> PyResult<Vec<PyObject>> {
        self.inner
            .values
            .iter()
            .map(|v| from_value(py, v))
            .collect()
    }
    #[getter]
    fn numeric(&self) -> bool {
        self.inner.numeric()
    }
    #[getter]
    fn name(&self) -> String {
        self.inner.name.clone()
    }
    #[getter]
    fn target(&self) -> f64 {
        self.inner.criteria.target
    }
    #[getter]
    fn cover_by(&self) -> String {
        self.inner.criteria.cover_by.clone()
    }
    #[getter]
    fn min_stay(&self) -> Option<f64> {
        self.inner.criteria.min_stay
    }
    #[getter]
    fn unit(&self) -> String {
        self.inner.unit.clone()
    }
    #[getter]
    fn text(&self) -> String {
        self.inner.text.clone()
    }
    #[getter]
    fn group(&self) -> &'static str {
        self.inner.group.as_str()
    }
    /// The ODD attribute the item buckets, when it is one's.
    #[getter]
    fn attribute(&self) -> Option<String> {
        self.inner.attribute.clone()
    }
    /// The measure a bucket's coverage is read from.
    #[getter]
    fn amount(&self) -> String {
        self.inner.criteria.amount()
    }

    /// The label of the bucket `value` falls in.
    fn bucket_of(&self, value: &Bound<'_, PyAny>) -> PyResult<String> {
        self.inner.bucket_of(&to_value(value)?).map_err(err)
    }
}

// ---------------------------------------------------------------------------
// Cells
// ---------------------------------------------------------------------------

/// Steps, seconds and metres per combination of an ODD's buckets.
#[pyclass(module = "openodd._core")]
struct Cells {
    inner: crate::cells::CellCounter,
}

#[pymethods]
impl Cells {
    #[new]
    fn new(odd: &Odd) -> Self {
        Cells {
            inner: crate::cells::CellCounter::new(&odd.inner),
        }
    }
    /// The attributes with buckets: the labels of a cell, in order.
    #[getter]
    fn attributes(&self) -> Vec<String> {
        self.inner.attributes.clone()
    }
    /// Steps counted so far.
    #[getter]
    fn ticks(&self) -> u64 {
        self.inner.ticks()
    }
    /// The cell of one step (one value per attribute of the ODD, in order).
    fn cell_of(&self, values: Vec<Bound<'_, PyAny>>) -> PyResult<Vec<String>> {
        let values = values.iter().map(to_value).collect::<PyResult<Vec<_>>>()?;
        self.inner.cell_of(&values).map_err(err)
    }
    /// Count one step that took `seconds` and covered `meters`; its cell.
    #[pyo3(signature = (values, seconds=0.0, meters=0.0))]
    fn add(
        &mut self,
        values: Vec<Bound<'_, PyAny>>,
        seconds: f64,
        meters: f64,
    ) -> PyResult<Vec<String>> {
        let values = values.iter().map(to_value).collect::<PyResult<Vec<_>>>()?;
        self.inner.count(&values, seconds, meters).map_err(err)
    }
    /// `{"attributes": [...], "rows": [[[label, ...], ticks, seconds, meters], ...]}`.
    fn to_json(&self) -> String {
        self.inner.to_json().to_string()
    }
}

// ---------------------------------------------------------------------------
// Conditions, attributes, modules
// ---------------------------------------------------------------------------

/// A condition of a module.
#[pyclass(frozen, module = "openodd._core")]
#[derive(Clone)]
struct Condition {
    inner: CoreCondition,
}

fn conditions(items: Option<Vec<Py<Condition>>>, py: Python<'_>) -> Vec<CoreCondition> {
    items
        .unwrap_or_default()
        .iter()
        .map(|c| c.borrow(py).inner.clone())
        .collect()
}

#[pymethods]
impl Condition {
    /// Conditions are built from an attribute (`speed.between(0, 60)`) or
    /// from others (`all_of`, `any_of`, `module_holds`), not directly.
    #[new]
    #[pyo3(text_signature = "()")]
    fn py_new() -> PyResult<Self> {
        Err(pyo3::exceptions::PyTypeError::new_err(
            "OddCondition: build one from an OddAttribute (is_in, between, ...) or with all_of, any_of, module_holds",
        ))
    }

    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn __repr__(&self) -> String {
        format!("<OddCondition {}>", self.inner.describe())
    }
    /// Whether it holds for `values` (by attribute name): `True`, `False`,
    /// `None` when a value it needs is missing, or `"inactive"`. `truth` holds
    /// the verdicts of the modules and labels it refers to.
    #[pyo3(signature = (values, truth=None))]
    fn evaluate(
        &self,
        py: Python<'_>,
        values: &Bound<'_, PyDict>,
        truth: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<PyObject> {
        let values = to_values(values)?;
        let mut t = HashMap::new();
        for (k, v) in truth.into_iter().flat_map(|d| d.iter()) {
            let verdict = if v.is_none() {
                Truth::Unknown
            } else if let Ok(b) = v.extract::<bool>() {
                if b {
                    Truth::True
                } else {
                    Truth::False
                }
            } else {
                Truth::Inactive
            };
            t.insert(k.str()?.to_string(), verdict);
        }
        truth_obj(py, self.inner.evaluate_plain(&values, &t))
    }

    /// The attributes it tests.
    fn attributes(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.inner.attributes(&mut out);
        out
    }
    /// The modules and labels it refers to.
    fn references(&self) -> Vec<String> {
        let mut out = std::collections::BTreeSet::new();
        self.inner.references(&mut out);
        out.into_iter().collect()
    }
}

/// The dimension a unit type names (`speed_km_per_h` -> `velocity`).
#[pyfunction]
fn unit_dimension(unit_type: &str) -> String {
    crate::units::same_type(unit_type).to_string()
}

#[pyfunction]
fn is_in(attribute: String, values: Vec<Bound<'_, PyAny>>) -> PyResult<Condition> {
    if values.is_empty() {
        return Err(PyValueError::new_err(format!(
            "{attribute}.is_in(): no values"
        )));
    }
    let values: Vec<Value> = values.iter().map(to_value).collect::<PyResult<_>>()?;
    let numbers = values.iter().filter_map(Value::number).collect();
    let labels = values.iter().map(Value::label).collect();
    Ok(Condition {
        inner: CoreCondition::Leaf {
            attribute,
            predicate: Predicate::InSet { labels, numbers },
        },
    })
}

#[pyfunction]
fn equals(attribute: String, value: &Bound<'_, PyAny>) -> PyResult<Condition> {
    Ok(Condition {
        inner: CoreCondition::Leaf {
            attribute,
            predicate: Predicate::Equal(to_value(value)?),
        },
    })
}

#[pyfunction]
#[pyo3(signature = (attribute, low=f64::NEG_INFINITY, high=f64::INFINITY, include_low=true, include_high=true))]
fn interval(
    attribute: String,
    low: f64,
    high: f64,
    include_low: bool,
    include_high: bool,
) -> Condition {
    Condition {
        inner: CoreCondition::Leaf {
            attribute,
            predicate: Predicate::Interval {
                low,
                high,
                include_low,
                include_high,
            },
        },
    }
}

#[pyfunction]
fn is_unknown(attribute: String) -> Condition {
    Condition {
        inner: CoreCondition::Missing { attribute },
    }
}

#[pyfunction]
fn all_of(py: Python<'_>, children: Vec<Py<Condition>>) -> PyResult<Condition> {
    Ok(Condition {
        inner: CoreCondition::all_of(conditions(Some(children), py)).map_err(err)?,
    })
}

#[pyfunction]
fn any_of(py: Python<'_>, children: Vec<Py<Condition>>) -> PyResult<Condition> {
    Ok(Condition {
        inner: CoreCondition::any_of(conditions(Some(children), py)).map_err(err)?,
    })
}

#[pyfunction]
#[pyo3(signature = (name, holds=true))]
fn module_holds(name: String, holds: bool) -> PyResult<Condition> {
    Ok(Condition {
        inner: CoreCondition::module_holds(name, holds).map_err(err)?,
    })
}

/// What a taxonomy declares a concept to be, as JSON: `kind`, and for a
/// number its `primitive` and `unit_type`, and its `literals`.
fn concept_value(concept: &crate::model::ConceptKind, literals: &[String]) -> serde_json::Value {
    use crate::model::ConceptKind as K;
    let mut out = match concept {
        K::Number {
            primitive,
            unit_type,
        } => {
            serde_json::json!({"kind": "number", "primitive": primitive, "unit_type": unit_type})
        }
        K::Boolean => serde_json::json!({"kind": "boolean"}),
        K::Categorical => serde_json::json!({"kind": "categorical"}),
        K::Derived => serde_json::json!({"kind": "derived"}),
        K::Other => serde_json::json!({"kind": "other"}),
    };
    out["literals"] = literals.to_vec().into();
    out
}

/// A measurable taxonomy concept.
#[pyclass(module = "openodd._core")]
#[derive(Clone)]
struct Attribute {
    inner: CoreAttribute,
}

#[pymethods]
impl Attribute {
    /// `probe`: the backend key the value is read by (`None`: always missing).
    #[new]
    #[pyo3(signature = (name, probe=None, *, unit="", text="", values=None, buckets=None, range=None, every=None, target=1.0, cover_by="hits", min_stay=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        name: String,
        probe: Option<String>,
        unit: &str,
        text: &str,
        values: Option<Vec<Bound<'_, PyAny>>>,
        buckets: Option<Vec<f64>>,
        range: Option<(f64, f64)>,
        every: Option<f64>,
        target: f64,
        cover_by: &str,
        min_stay: Option<f64>,
    ) -> PyResult<Self> {
        let probe = match probe {
            Some(spec) => Probe::External {
                kind: "code".into(),
                spec,
            },
            None => Probe::Missing,
        };
        let criteria = Criteria {
            target,
            cover_by: cover_by.into(),
            min_stay,
        };
        let mut inner =
            CoreAttribute::new(name.clone(), probe, unit, text, criteria).map_err(err)?;
        let given = values.is_some() as u8 + buckets.is_some() as u8 + range.is_some() as u8;
        if given == 0 {
            if every.is_some() {
                return Err(PyValueError::new_err(format!(
                    "OddAttribute({name}): every needs a range"
                )));
            }
        } else {
            if given > 1 {
                return Err(PyValueError::new_err(format!(
                    "cover(odd.{name}): give exactly one of values, buckets or range (with every)"
                )));
            }
            let b = if let Some(values) = values {
                Buckets::Values(values.iter().map(to_value).collect::<PyResult<_>>()?)
            } else if let Some(edges) = buckets {
                Buckets::Edges(edges)
            } else {
                let (low, high) = range.unwrap();
                let every = every.ok_or_else(|| {
                    PyValueError::new_err(format!("cover(odd.{name}): range needs every"))
                })?;
                Buckets::Range { low, high, every }
            };
            inner.set_buckets(b).map_err(err)?;
        }
        Ok(Attribute { inner })
    }

    #[getter]
    fn name(&self) -> String {
        self.inner.name.clone()
    }
    #[getter]
    fn unit(&self) -> String {
        self.inner.unit.clone()
    }
    #[getter]
    fn text(&self) -> String {
        self.inner.text.clone()
    }
    #[getter]
    fn target(&self) -> f64 {
        self.inner.criteria.target
    }
    #[getter]
    fn cover_by(&self) -> String {
        self.inner.criteria.cover_by.clone()
    }
    #[getter]
    fn min_stay(&self) -> Option<f64> {
        self.inner.criteria.min_stay
    }
    /// `(kind, spec)` of the probe: `("probe", "speed_kph")`, `("measure", ...)`,
    /// `("code", key)`, `("derived", "")` or `("missing", "")`.
    #[getter]
    fn probe(&self) -> (String, String) {
        match &self.inner.probe {
            Probe::Missing => ("missing".into(), String::new()),
            Probe::External { kind, spec } => (kind.clone(), spec.clone()),
            Probe::Derived(_) => ("derived".into(), String::new()),
        }
    }
    #[getter]
    fn item(&self) -> Option<Bucketing> {
        self.inner.item.clone().map(|inner| Bucketing { inner })
    }
    /// What the taxonomy declares it to be, as JSON: `kind` (`number`,
    /// `boolean`, `categorical`, `derived`, or `other` when no taxonomy
    /// declares it), a number's `primitive` and `unit_type`, and a
    /// categorical's `literals`.
    fn concept_json(&self) -> String {
        concept_value(&self.inner.concept, &self.inner.literals).to_string()
    }

    /// The concepts a derived categorical is defined by, measured or not
    /// (empty otherwise).
    #[getter]
    fn defined_by(&self) -> Vec<String> {
        self.inner.defined_by.clone()
    }

    /// The attributes a derived attribute is worked out from (empty otherwise).
    #[getter]
    fn derived_from(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Probe::Derived(rules) = &self.inner.probe {
            for (_, c) in rules {
                c.attributes(&mut out);
            }
        }
        let mut seen = std::collections::HashSet::new();
        out.retain(|a| seen.insert(a.clone()));
        out
    }
}

/// A table of units: the built-in ones, and those added.
#[pyclass(module = "openodd._core")]
struct Units {
    inner: crate::units::Units,
}

#[pymethods]
impl Units {
    #[new]
    fn new() -> Self {
        Units {
            inner: crate::units::Units::new(),
        }
    }
    /// Add an OpenODD `conversion:` block: `{type: {from: {to: {scale, offset}}}}`.
    fn add_conversions(&mut self, conversion: &Bound<'_, PyDict>) -> PyResult<()> {
        let mut out = Vec::new();
        for (unit_type, sources) in conversion.iter() {
            let Ok(sources) = sources.downcast::<PyDict>() else {
                continue;
            };
            for (src, targets) in sources.iter() {
                let Ok(targets) = targets.downcast::<PyDict>() else {
                    continue;
                };
                for (dst, spec) in targets.iter() {
                    let get = |k: &str, d: f64| -> PyResult<f64> {
                        match spec
                            .downcast::<PyDict>()
                            .ok()
                            .and_then(|m| m.get_item(k).ok().flatten())
                        {
                            Some(v) => v.extract(),
                            None => Ok(d),
                        }
                    };
                    out.push(crate::units::Conversion {
                        unit_type: unit_type.str()?.to_string(),
                        from: src.str()?.to_string(),
                        to: dst.str()?.to_string(),
                        scale: get("scale", 1.0)?,
                        offset: get("offset", 0.0)?,
                    });
                }
            }
        }
        self.inner.add_conversions(&out);
        Ok(())
    }
    fn unit_type(&self, unit: &str) -> Option<String> {
        self.inner.unit_type(unit).map(String::from)
    }
    fn convert(&self, value: f64, from_unit: &str, to_unit: &str) -> PyResult<f64> {
        self.inner.convert(value, from_unit, to_unit).map_err(err)
    }
    fn check_type(&self, unit: &str, unit_type: &str) -> PyResult<()> {
        self.inner.check_type(unit, unit_type).map_err(err)
    }
}

/// A named rule of an ODD.
#[pyclass(module = "openodd._core")]
#[derive(Clone)]
struct Module {
    inner: CoreModule,
}

#[pymethods]
impl Module {
    #[new]
    #[pyo3(signature = (name, *, include_and=None, include_or=None, exclude_and=None, exclude_or=None, labels=None, active=true, text="", situation=false, target=1.0, cover_by="hits", min_stay=None, metadata=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        name: String,
        include_and: Option<Vec<Py<Condition>>>,
        include_or: Option<Vec<Py<Condition>>>,
        exclude_and: Option<Vec<Py<Condition>>>,
        exclude_or: Option<Vec<Py<Condition>>>,
        labels: Option<Vec<String>>,
        active: bool,
        text: &str,
        situation: bool,
        target: f64,
        cover_by: &str,
        min_stay: Option<f64>,
        metadata: Option<&str>,
    ) -> PyResult<Self> {
        let (ia, io, ea, eo) = (
            conditions(include_and, py),
            conditions(include_or, py),
            conditions(exclude_and, py),
            conditions(exclude_or, py),
        );
        if !ia.is_empty() && !io.is_empty() {
            return Err(PyValueError::new_err(format!(
                "OddModule({name}): one include section, INCLUDE_AND or INCLUDE_OR"
            )));
        }
        if !ea.is_empty() && !eo.is_empty() {
            return Err(PyValueError::new_err(format!(
                "OddModule({name}): one exclude section, EXCLUDE_AND or EXCLUDE_OR"
            )));
        }
        let include = if !ia.is_empty() {
            Some(Section {
                all: true,
                conditions: ia,
            })
        } else if !io.is_empty() {
            Some(Section {
                all: false,
                conditions: io,
            })
        } else {
            None
        };
        let exclude = if !ea.is_empty() {
            Some(Section {
                all: true,
                conditions: ea,
            })
        } else if !eo.is_empty() {
            Some(Section {
                all: false,
                conditions: eo,
            })
        } else {
            None
        };
        let mut inner = CoreModule::new(name.clone(), include, exclude).map_err(err)?;
        inner.labels = labels.unwrap_or_default();
        inner.active = active;
        inner.text = text.into();
        if let Some(m) = metadata {
            inner.metadata =
                serde_json::from_str(m).map_err(|e| PyValueError::new_err(e.to_string()))?;
        }
        let criteria = Criteria {
            target,
            cover_by: cover_by.into(),
            min_stay,
        };
        if situation {
            inner.as_situation(criteria).map_err(err)?;
        } else if criteria != Criteria::default() {
            return Err(PyValueError::new_err(format!(
                "OddModule({name}): target, cover_by and min_stay need situation=True"
            )));
        }
        Ok(Module { inner })
    }

    /// Cover the module as a situation.
    #[pyo3(signature = (*, target=1.0, cover_by="hits", min_stay=None))]
    fn as_situation(&mut self, target: f64, cover_by: &str, min_stay: Option<f64>) -> PyResult<()> {
        self.inner
            .as_situation(Criteria {
                target,
                cover_by: cover_by.into(),
                min_stay,
            })
            .map_err(err)
    }

    #[getter]
    fn name(&self) -> String {
        self.inner.name.clone()
    }
    #[getter]
    fn labels(&self) -> Vec<String> {
        self.inner.labels.clone()
    }
    #[getter]
    fn active(&self) -> bool {
        self.inner.active
    }
    #[setter]
    fn set_active(&mut self, active: bool) {
        self.inner.active = active;
    }
    #[getter]
    fn text(&self) -> String {
        self.inner.text.clone()
    }
    #[getter]
    fn item(&self) -> Option<Bucketing> {
        self.inner.item.clone().map(|inner| Bucketing { inner })
    }
    #[getter]
    fn situation(&self) -> bool {
        self.inner.situation()
    }
    /// `(op, [condition, ...])` of the include and exclude sections.
    #[getter]
    fn sections(&self) -> Vec<(String, Vec<Condition>)> {
        [
            ("include", &self.inner.include),
            ("exclude", &self.inner.exclude),
        ]
        .into_iter()
        .filter_map(|(kind, s)| {
            s.as_ref().map(|s| {
                (
                    format!("{kind}_{}", if s.all { "and" } else { "or" }),
                    s.conditions
                        .iter()
                        .cloned()
                        .map(|inner| Condition { inner })
                        .collect(),
                )
            })
        })
        .collect()
    }
    fn describe_json(&self) -> String {
        self.inner.describe().to_string()
    }
    fn metadata_json(&self) -> String {
        serde_json::to_string(&self.inner.metadata).expect("JSON")
    }
}

// ---------------------------------------------------------------------------
// The ODD
// ---------------------------------------------------------------------------

/// An ODD, and what it was read from.
#[pyclass(frozen, module = "openodd._core")]
struct Odd {
    inner: model::Odd,
    transmission: Option<Transmission>,
    sources: Vec<crate::transmission::Origin>,
    version: Option<String>,
}

impl Odd {
    fn from_loaded(l: Loaded) -> Self {
        Odd {
            inner: l.odd,
            transmission: Some(l.transmission),
            sources: l.sources,
            version: l.version,
        }
    }
}

#[pymethods]
impl Odd {
    #[new]
    #[pyo3(signature = (name, attributes, modules=None, *, roots=None, text=""))]
    fn new(
        py: Python<'_>,
        name: String,
        attributes: Vec<Py<Attribute>>,
        modules: Option<Vec<Py<Module>>>,
        roots: Option<Vec<String>>,
        text: &str,
    ) -> PyResult<Self> {
        let attributes = attributes
            .iter()
            .map(|a| a.borrow(py).inner.clone())
            .collect();
        let modules = modules
            .unwrap_or_default()
            .iter()
            .map(|m| m.borrow(py).inner.clone())
            .collect();
        let inner = model::Odd::new(name, attributes, modules, roots, text).map_err(err)?;
        Ok(Odd {
            inner,
            transmission: None,
            sources: vec![],
            version: None,
        })
    }

    #[getter]
    fn name(&self) -> String {
        self.inner.name.clone()
    }
    #[getter]
    fn text(&self) -> String {
        self.inner.text.clone()
    }
    #[getter]
    fn roots(&self) -> Vec<String> {
        self.inner.roots.clone()
    }
    #[getter]
    fn attributes(&self) -> Vec<Attribute> {
        self.inner
            .attributes
            .iter()
            .cloned()
            .map(|inner| Attribute { inner })
            .collect()
    }
    #[getter]
    fn modules(&self) -> Vec<Module> {
        self.inner
            .modules
            .iter()
            .cloned()
            .map(|inner| Module { inner })
            .collect()
    }
    /// What the root modules declare as `version` in their METADATA.
    #[getter]
    fn version(&self) -> Option<String> {
        self.version.clone()
    }
    /// The revision: the digest of the files the ODD was read from (`None`
    /// for an ODD built in code).
    #[getter]
    fn revision(&self) -> Option<String> {
        self.transmission.as_ref().map(Transmission::revision)
    }
    /// A digest of what the ODD is once built, whatever it was read from.
    #[getter]
    fn structure_digest(&self) -> String {
        self.inner.structure_digest()
    }

    /// The ODD as RDF in Turtle (see `docs/rdf.md`). `base`: the IRI every
    /// IRI it gets starts with (`urn:openodd:<name>:` by default);
    /// `referenced_only`: only the attributes its conditions test.
    #[pyo3(signature = (base=None, referenced_only=false))]
    fn to_turtle(&self, base: Option<String>, referenced_only: bool) -> String {
        crate::rdf::to_turtle(
            &self.inner,
            &crate::rdf::TurtleOptions {
                base,
                referenced_only,
            },
        )
    }

    /// `(inside, assumed, {module: True | False | None | "inactive"})`.
    fn evaluate<'py>(
        &self,
        py: Python<'py>,
        values: &Bound<'py, PyDict>,
    ) -> PyResult<(bool, bool, Bound<'py, PyDict>)> {
        let verdict = self.inner.evaluate(&to_values(values)?);
        let modules = PyDict::new(py);
        for (name, t) in verdict.modules {
            modules.set_item(name, truth(py, t)?)?;
        }
        Ok((verdict.inside, verdict.assumed, modules))
    }

    /// `values` with every derived attribute worked out (a new dict).
    fn complete<'py>(
        &self,
        py: Python<'py>,
        values: &Bound<'py, PyDict>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let mut v = to_values(values)?;
        self.inner.complete(&mut v);
        let out = values.copy()?;
        for a in &self.inner.attributes {
            if a.derived() {
                out.set_item(&a.name, from_value(py, &v[&a.name])?)?;
            }
        }
        Ok(out)
    }

    fn outside_buckets(&self, attribute: &str) -> Vec<String> {
        self.inner.outside_buckets(attribute)
    }

    fn unmeasured(&self) -> Vec<String> {
        self.inner.unmeasured()
    }

    /// The ODD's definition as JSON.
    fn definition_json(&self) -> String {
        self.inner.definition().to_string()
    }

    /// The transmission's manifest as JSON (`None` for an ODD built in code).
    fn manifest_json(&self) -> Option<String> {
        self.transmission
            .as_ref()
            .map(|t| serde_json::to_string(&t.manifest()).expect("JSON"))
    }

    /// The git sources read, as JSON.
    fn sources_json(&self) -> String {
        serde_json::to_string(&self.sources).expect("JSON")
    }

    /// `[(name, sha256, text, origin JSON or None)]` of the files read.
    fn files(&self) -> Vec<(String, String, String, Option<String>)> {
        self.transmission
            .iter()
            .flat_map(|t| t.files.iter())
            .map(|f| {
                (
                    f.name.clone(),
                    f.sha256(),
                    f.text(),
                    f.origin
                        .as_ref()
                        .map(|o| serde_json::to_string(o).expect("JSON")),
                )
            })
            .collect()
    }

    /// The transmission as a deterministic `.tar.gz`.
    fn archive<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyBytes>>> {
        match &self.transmission {
            None => Ok(None),
            Some(t) => Ok(Some(PyBytes::new(py, &t.to_archive().map_err(err)?))),
        }
    }

    fn __repr__(&self) -> String {
        format!("OddDefinition({:?})", self.inner.name)
    }
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

/// A Python backend as a resolver: an object with `reader_keys()`,
/// `probe_unit(spec)` and `reader_unit(key, value)` (raising ValueError).
struct PyResolver(PyObject);

impl Resolver for PyResolver {
    fn reader_keys(&self) -> Vec<String> {
        Python::with_gil(|py| {
            self.0
                .call_method0(py, "reader_keys")
                .and_then(|r| r.extract(py))
                .unwrap_or_default()
        })
    }
    fn probe_unit(&self, spec: &str) -> Result<String, String> {
        Python::with_gil(|py| match self.0.call_method1(py, "probe_unit", (spec,)) {
            Ok(r) => r.extract::<String>(py).map_err(|e| e.to_string()),
            Err(e) => Err(e.value(py).to_string()),
        })
    }
    fn reader_unit(&self, key: &str, value: &str) -> Result<String, String> {
        Python::with_gil(
            |py| match self.0.call_method1(py, "reader_unit", (key, value)) {
                Ok(r) => r.extract::<String>(py).map_err(|e| e.to_string()),
                Err(e) => Err(e.value(py).to_string()),
            },
        )
    }
}

fn yaml_node(text: Option<&str>) -> PyResult<Option<Node>> {
    match text {
        None => Ok(None),
        Some(t) => Ok(parse_all(t).map_err(err)?.into_iter().next()),
    }
}

#[pyfunction]
fn load_binding(path: PathBuf, resolver: PyObject) -> PyResult<Odd> {
    loader::load_binding(&path, &PyResolver(resolver))
        .map(Odd::from_loaded)
        .map_err(err)
}

/// The ODD a file declares, measured by nothing (`loader::load_declared`).
#[pyfunction]
fn load_declared(path: PathBuf, resolver: PyObject) -> PyResult<Odd> {
    loader::load_declared(&path, &PyResolver(resolver))
        .map(Odd::from_loaded)
        .map_err(err)
}

#[pyfunction]
fn load_file(path: PathBuf, resolver: PyObject) -> PyResult<Odd> {
    loader::load_file(&path, &PyResolver(resolver))
        .map(Odd::from_loaded)
        .map_err(err)
}

/// `sources`: paths (`str` or `os.PathLike`), YAML text, or `(url, rev, path)`
/// for a file in git. `bindings` and `situations` as YAML (or JSON) text.
#[pyfunction]
#[pyo3(signature = (sources, resolver, *, bindings=None, name=None, text="", situations=None))]
fn load_openodd(
    sources: &Bound<'_, PyList>,
    resolver: PyObject,
    bindings: Option<&str>,
    name: Option<String>,
    text: &str,
    situations: Option<&str>,
) -> PyResult<Odd> {
    let mut srcs = Vec::new();
    for s in sources.iter() {
        if let Ok((url, rev, path)) = s.extract::<(String, String, String)>() {
            srcs.push(Source::Git(GitSource::new(url, rev, path).map_err(err)?));
        } else if let Ok(t) = s.extract::<String>() {
            srcs.push(Source::Text(t));
        } else {
            srcs.push(Source::Path(s.extract::<PathBuf>()?));
        }
    }
    let options = Options {
        bindings: yaml_node(bindings)?,
        name,
        text: text.into(),
        situations: yaml_node(situations)?,
    };
    loader::load_openodd(&srcs, &options, &PyResolver(resolver))
        .map(Odd::from_loaded)
        .map_err(err)
}

/// Read an ODD back from its transmission archive.
#[pyfunction]
fn load_archive(archive: &[u8], resolver: PyObject) -> PyResult<Odd> {
    let t = Transmission::from_archive(archive).map_err(err)?;
    loader::load_transmission(&t, &PyResolver(resolver))
        .map(Odd::from_loaded)
        .map_err(err)
}

/// The manifest (JSON) of a transmission archive, without reading the ODD.
#[pyfunction]
fn archive_manifest(archive: &[u8]) -> PyResult<String> {
    let t = Transmission::from_archive(archive).map_err(err)?;
    Ok(serde_json::to_string(&t.manifest()).expect("JSON"))
}

/// The files of `url` at `rev`, fetched into the cache if need be: `(root, commit)`.
#[pyfunction]
fn fetch(url: &str, rev: &str) -> PyResult<(PathBuf, String)> {
    let co = crate::sources::fetch(url, rev).map_err(err)?;
    Ok((co.root, co.commit))
}

/// Where repositories and checkouts are cached.
#[pyfunction]
fn cache_dir() -> PathBuf {
    crate::sources::cache_dir()
}

#[pyfunction]
#[pyo3(signature = (value, from_unit, to_unit))]
fn convert(value: f64, from_unit: &str, to_unit: &str) -> PyResult<f64> {
    crate::units::convert(value, from_unit, to_unit).map_err(err)
}

#[pyfunction]
fn normalize_unit(unit: &str) -> String {
    crate::units::normalize_unit(unit)
}

#[pyfunction]
fn value_label(value: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(to_value(value)?.label())
}

// ---------------------------------------------------------------------------
// Coverage reports
// ---------------------------------------------------------------------------

/// An item or a cross merged over runs.
#[pyclass(frozen, module = "openodd._core")]
#[derive(Clone)]
struct MergedEntry {
    inner: crate::report::MergedEntry,
}

#[pymethods]
impl MergedEntry {
    #[getter]
    fn name(&self) -> String {
        self.inner.name.clone()
    }
    #[getter]
    fn group(&self) -> String {
        self.inner.group.clone()
    }
    #[getter]
    fn kind(&self) -> String {
        self.inner.kind.clone()
    }
    #[getter]
    fn event(&self) -> String {
        self.inner.event.clone()
    }
    #[getter]
    fn text(&self) -> String {
        self.inner.text.clone()
    }
    #[getter]
    fn target(&self) -> f64 {
        self.inner.target
    }
    #[getter]
    fn buckets(&self) -> Vec<String> {
        self.inner.buckets.clone()
    }
    #[getter]
    fn unit(&self) -> String {
        self.inner.unit.clone()
    }
    #[getter]
    fn items(&self) -> Vec<String> {
        self.inner.items.clone()
    }
    #[getter]
    fn hits(&self) -> indexmap::IndexMap<String, i64> {
        self.inner.hits.clone()
    }
    #[getter]
    fn runs(&self) -> indexmap::IndexMap<String, i64> {
        self.inner.runs.clone()
    }
    #[getter]
    fn hit_by(&self) -> indexmap::IndexMap<String, Vec<usize>> {
        self.inner.hit_by.clone()
    }
    #[getter]
    fn out_of_range(&self) -> indexmap::IndexMap<String, i64> {
        self.inner.out_of_range.clone()
    }
    #[getter]
    fn samples(&self) -> i64 {
        self.inner.samples
    }
    #[getter]
    fn ignored(&self) -> i64 {
        self.inner.ignored
    }
    #[getter]
    fn outside(&self) -> Vec<String> {
        self.inner.outside.clone()
    }
    #[getter]
    fn cover_by(&self) -> String {
        self.inner.cover_by.clone()
    }
    #[getter]
    fn min_stay(&self) -> Option<f64> {
        self.inner.min_stay
    }
    #[getter]
    fn targets(&self) -> Vec<String> {
        self.inner.targets()
    }
    #[getter]
    fn covered(&self) -> Vec<String> {
        self.inner.covered()
    }
    #[getter]
    fn holes(&self) -> Vec<String> {
        self.inner.holes()
    }
    #[getter]
    fn grade(&self) -> f64 {
        self.inner.grade()
    }
    fn amount(&self, bucket: &str) -> f64 {
        self.inner.amount(bucket)
    }
    fn is_covered(&self, bucket: &str) -> bool {
        self.inner.is_covered(bucket)
    }
    fn exposure_of(&self, bucket: &str) -> indexmap::IndexMap<String, Option<f64>> {
        self.inner.exposure_of(bucket)
    }
    fn to_json(&self) -> String {
        self.inner.to_json().to_string()
    }
    fn __repr__(&self) -> String {
        format!("MergedEntry({:?})", self.inner.name)
    }
}

/// Coverage merged over a number of runs.
#[pyclass(frozen, module = "openodd._core")]
#[derive(Clone)]
struct CoverageReport {
    inner: crate::report::CoverageReport,
}

#[pymethods]
impl CoverageReport {
    #[getter]
    fn runs(&self) -> i64 {
        self.inner.runs
    }
    #[getter]
    fn scenarios(&self) -> indexmap::IndexMap<String, i64> {
        self.inner.scenarios.clone()
    }
    #[getter]
    fn entries(&self) -> Vec<MergedEntry> {
        self.inner
            .entries
            .iter()
            .cloned()
            .map(|inner| MergedEntry { inner })
            .collect()
    }
    fn groups(&self) -> Vec<String> {
        self.inner.groups()
    }
    fn group_grade(&self, group: &str) -> f64 {
        self.inner.group_grade(group)
    }
    /// ODD name -> its exposure, as JSON.
    fn odds_json(&self) -> String {
        serde_json::Value::Object(
            self.inner
                .odds
                .iter()
                .map(|(k, v)| (k.clone(), v.to_json()))
                .collect(),
        )
        .to_string()
    }
    fn to_json(&self) -> String {
        self.inner.to_json().to_string()
    }
    #[pyo3(signature = (max_holes=20))]
    fn to_markdown(&self, max_holes: usize) -> String {
        self.inner.to_markdown(max_holes)
    }
    fn cases_json(&self) -> String {
        serde_json::Value::Array(self.inner.cases.iter().map(|c| c.to_json()).collect()).to_string()
    }
    /// The rule parts the runs followed, each with what it rests on, as JSON.
    fn assumptions_json(&self) -> String {
        serde_json::Value::Array(self.inner.assumptions.iter().map(|a| a.to_json()).collect())
            .to_string()
    }
    /// The naturalistic failure rate of the weighted runs, per scenario and
    /// environment, as JSON.
    fn weighted_outcomes_json(&self) -> String {
        serde_json::Value::Array(
            self.inner
                .weighted_outcomes
                .iter()
                .map(|g| g.to_json())
                .collect(),
        )
        .to_string()
    }
    /// The runs' outcomes per ODD cell, per scenario, environment and
    /// attribute list, as JSON.
    fn cell_flakiness_json(&self) -> String {
        serde_json::Value::Array(
            self.inner
                .cell_flakiness
                .iter()
                .map(|g| g.to_json())
                .collect(),
        )
        .to_string()
    }
}

// ---------------------------------------------------------------------------
// The coverage view (crates/openodd-coverage-view)
// ---------------------------------------------------------------------------

/// Coverage documents, read once, for matrices and their HTML.
#[pyclass(frozen, module = "openodd._core")]
struct CoverageView {
    inner: openodd_coverage_view::Dataset,
}

fn view_query(query_json: &str) -> PyResult<openodd_coverage_view::Query> {
    let raw: serde_json::Value =
        serde_json::from_str(query_json).map_err(|e| PyValueError::new_err(e.to_string()))?;
    openodd_coverage_view::Query::from_json(&raw).map_err(PyValueError::new_err)
}

fn view_options(
    id: &str,
    link: Option<String>,
    labels: Option<indexmap::IndexMap<String, String>>,
) -> PyResult<openodd_coverage_view::html::Options> {
    let mut opts = openodd_coverage_view::html::Options {
        id: id.to_string(),
        link,
        ..Default::default()
    };
    for (k, v) in labels.unwrap_or_default() {
        if !opts.labels.set(&k, &v) {
            return Err(PyValueError::new_err(format!("no such label: {k}")));
        }
    }
    Ok(opts)
}

#[pymethods]
impl CoverageView {
    #[new]
    fn new(documents_json: &str) -> PyResult<Self> {
        let docs: Vec<serde_json::Value> = serde_json::from_str(documents_json)
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(CoverageView {
            inner: openodd_coverage_view::Dataset::from_documents(&docs),
        })
    }
    #[getter]
    fn attributes(&self) -> Vec<String> {
        self.inner.attributes()
    }
    #[getter]
    fn scenarios(&self) -> Vec<String> {
        self.inner.scenarios()
    }
    #[getter]
    fn environments(&self) -> Vec<Option<String>> {
        self.inner.environments()
    }
    #[getter]
    fn runs(&self) -> usize {
        self.inner.runs.len()
    }
    fn matrix_json(&self, query_json: &str) -> PyResult<String> {
        Ok(self
            .inner
            .matrix(&view_query(query_json)?)
            .to_json()
            .to_string())
    }
    #[pyo3(signature = (query_json, id="", link=None, labels=None))]
    fn fragment(
        &self,
        query_json: &str,
        id: &str,
        link: Option<String>,
        labels: Option<indexmap::IndexMap<String, String>>,
    ) -> PyResult<String> {
        let m = self.inner.matrix(&view_query(query_json)?);
        Ok(openodd_coverage_view::html::fragment(
            &self.inner,
            &m,
            &view_options(id, link, labels)?,
        ))
    }
    #[pyo3(signature = (query_json, depth=2, id="", labels=None))]
    fn explorer(
        &self,
        query_json: &str,
        depth: usize,
        id: &str,
        labels: Option<indexmap::IndexMap<String, String>>,
    ) -> PyResult<String> {
        Ok(openodd_coverage_view::html::explorer(
            &self.inner,
            &view_query(query_json)?,
            depth,
            &view_options(id, None, labels)?,
        ))
    }
}

#[pyfunction]
fn coverage_view_styles() -> &'static str {
    openodd_coverage_view::html::styles()
}

#[pyfunction]
fn coverage_view_script() -> &'static str {
    openodd_coverage_view::html::script()
}

#[pyfunction]
fn coverage_view_page(title: &str, body: &str) -> String {
    openodd_coverage_view::html::page(title, body)
}

/// The drawn cases of coverage documents, read once, for the case plot.
#[pyclass(frozen, module = "openodd._core")]
struct CasePlot {
    inner: openodd_coverage_view::CaseSet,
    /// The flaky models, by selection of runs (scenario, environment, basis),
    /// fitted on first use: each keeps its grids (a pair and its transpose
    /// are one) and the cases' pass probabilities across calls.
    models:
        std::sync::Mutex<std::collections::HashMap<String, crate::case_prediction::CasePredictor>>,
}

impl CasePlot {
    /// The model of `query`'s selection. As a predictor its grids carry the
    /// pass probability only (what the colour needs);
    /// `CasePredictor::grid_with` gives the full metrics.
    fn with_model<T>(
        &self,
        query: &openodd_coverage_view::CaseQuery,
        f: impl FnOnce(&crate::case_prediction::CasePredictor) -> T,
    ) -> T {
        let mut models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        let model = models.entry(model_key(query)).or_insert_with(|| {
            crate::case_prediction::CasePredictor::new(&self.inner, query).with_detail(false)
        });
        f(model)
    }
}

/// A selection of runs and the basis it is placed on: one model each.
fn model_key(query: &openodd_coverage_view::CaseQuery) -> String {
    serde_json::json!([
        query.scenario,
        query.environment,
        query.basis.as_str(),
        query.window()
    ])
    .to_string()
}

fn case_query(query_json: &str) -> PyResult<openodd_coverage_view::CaseQuery> {
    let raw: serde_json::Value =
        serde_json::from_str(query_json).map_err(|e| PyValueError::new_err(e.to_string()))?;
    openodd_coverage_view::CaseQuery::from_json(&raw).map_err(PyValueError::new_err)
}

fn case_options(
    id: &str,
    link: Option<String>,
    table: bool,
    rings: bool,
    labels: Option<indexmap::IndexMap<String, String>>,
) -> PyResult<openodd_coverage_view::case_plot::Options> {
    case_options_with(id, link, table, rings, labels, "{}")
}

/// [`case_options`], plus `{"drift_leaders": bool, "knobs": {attribute:
/// [scale, offset]}}` from JSON.
fn case_options_with(
    id: &str,
    link: Option<String>,
    table: bool,
    rings: bool,
    labels: Option<indexmap::IndexMap<String, String>>,
    extra_json: &str,
) -> PyResult<openodd_coverage_view::case_plot::Options> {
    let extra: serde_json::Value =
        serde_json::from_str(extra_json).map_err(|e| PyValueError::new_err(e.to_string()))?;
    let mut knobs = indexmap::IndexMap::new();
    if let Some(map) = extra.get("knobs").and_then(serde_json::Value::as_object) {
        for (k, v) in map {
            let pair = v
                .as_array()
                .filter(|p| p.len() == 2)
                .and_then(|p| Some((p[0].as_f64()?, p[1].as_f64()?)))
                .ok_or_else(|| PyValueError::new_err(format!("knob {k}: (scale, offset)")))?;
            knobs.insert(k.clone(), pair);
        }
    }
    let mut opts = openodd_coverage_view::case_plot::Options {
        id: id.to_string(),
        link,
        table,
        instability_rings: rings,
        drift_leaders: extra
            .get("drift_leaders")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        knobs,
        ..Default::default()
    };
    for (k, v) in labels.unwrap_or_default() {
        if !opts.labels.set(&k, &v) {
            return Err(PyValueError::new_err(format!("no such label: {k}")));
        }
    }
    Ok(opts)
}

#[pymethods]
impl CasePlot {
    #[new]
    fn new(documents_json: &str) -> PyResult<Self> {
        let docs: Vec<serde_json::Value> = serde_json::from_str(documents_json)
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(CasePlot {
            inner: openodd_coverage_view::CaseSet::from_documents(&docs),
            models: Default::default(),
        })
    }
    #[getter]
    fn attributes(&self) -> Vec<String> {
        self.inner.attributes()
    }
    #[getter]
    fn scenarios(&self) -> Vec<String> {
        self.inner.scenarios()
    }
    #[getter]
    fn cases(&self) -> usize {
        self.inner.cases.len()
    }
    #[getter]
    fn runs(&self) -> usize {
        self.inner.runs()
    }
    #[getter]
    fn skipped(&self) -> (usize, usize) {
        (self.inner.without_case, self.inner.without_outcome)
    }
    #[pyo3(signature = (query_json, prediction=true))]
    fn data_json(&self, query_json: &str, prediction: bool) -> PyResult<String> {
        use openodd_coverage_view::prediction::Predictor;
        let query = case_query(query_json)?;
        let plot = self.inner.plot(&query);
        let mut out = plot.to_json();
        if prediction {
            self.with_model(&query, |predictor| {
                out["prediction"] = match predictor.grid_with(&plot, true) {
                    Ok(g) => g.to_json(),
                    Err(why) => serde_json::json!({"unavailable": why}),
                };
                let refs: Vec<_> = plot.cases.iter().collect();
                if let Some(cases) = out["cases"].as_array_mut() {
                    for (json, p) in cases.iter_mut().zip(predictor.pass_probabilities(&refs)) {
                        json["predicted_pass_probability"] = serde_json::json!(p);
                    }
                }
            });
        }
        Ok(out.to_string())
    }
    #[pyo3(signature = (query_json, id="", link=None, table=true, prediction=true, rings=false, labels=None, extra_json="{}"))]
    #[allow(clippy::too_many_arguments)]
    fn fragment(
        &self,
        query_json: &str,
        id: &str,
        link: Option<String>,
        table: bool,
        prediction: bool,
        rings: bool,
        labels: Option<indexmap::IndexMap<String, String>>,
        extra_json: &str,
    ) -> PyResult<String> {
        let query = case_query(query_json)?;
        let plot = self.inner.plot(&query);
        let opts = case_options_with(id, link, table, rings, labels, extra_json)?;
        if !prediction {
            return Ok(openodd_coverage_view::case_plot::fragment(
                &self.inner,
                &plot,
                &opts,
            ));
        }
        Ok(self.with_model(&query, |p| {
            openodd_coverage_view::case_plot::fragment_with(&self.inner, &plot, &opts, Some(p))
        }))
    }
    #[pyo3(signature = (query_json, id="", labels=None))]
    fn table(
        &self,
        query_json: &str,
        id: &str,
        labels: Option<indexmap::IndexMap<String, String>>,
    ) -> PyResult<String> {
        let plot = self.inner.plot(&case_query(query_json)?);
        Ok(openodd_coverage_view::case_plot::table(
            &plot,
            &case_options(id, None, true, false, labels)?,
        ))
    }
    #[pyo3(signature = (query_json, id="", table=true, prediction=true, rings=false, labels=None, extra_json="{}"))]
    #[allow(clippy::too_many_arguments)]
    fn explorer(
        &self,
        query_json: &str,
        id: &str,
        table: bool,
        prediction: bool,
        rings: bool,
        labels: Option<indexmap::IndexMap<String, String>>,
        extra_json: &str,
    ) -> PyResult<String> {
        use openodd_coverage_view::cases::Basis;
        use openodd_coverage_view::prediction::{ByBasis, Predictor};
        let query = case_query(query_json)?;
        let opts = case_options_with(id, None, table, rings, labels, extra_json)?;
        if !prediction {
            return Ok(openodd_coverage_view::case_plot::explorer(
                &self.inner,
                &query,
                &opts,
            ));
        }
        // A model per basis: the explorer renders both when it can.
        let queries =
            [Basis::Drawn, Basis::Measured].map(|basis| openodd_coverage_view::CaseQuery {
                basis,
                ..query.clone()
            });
        let mut models = self.models.lock().unwrap_or_else(|e| e.into_inner());
        for q in &queries {
            models.entry(model_key(q)).or_insert_with(|| {
                crate::case_prediction::CasePredictor::new(&self.inner, q).with_detail(false)
            });
        }
        let [drawn, measured] = queries.map(|q| &models[&model_key(&q)] as &dyn Predictor);
        let by = ByBasis {
            drawn: Some(drawn),
            measured: Some(measured),
        };
        Ok(openodd_coverage_view::case_plot::explorer_with(
            &self.inner,
            &query,
            &opts,
            Some(&by as &dyn Predictor),
        ))
    }
    /// The drift of each attribute (drawn against measured) as JSON.
    #[pyo3(signature = (query_json, extra_json="{}"))]
    fn drift_json(&self, query_json: &str, extra_json: &str) -> PyResult<String> {
        let opts = case_options_with("", None, true, false, None, extra_json)?;
        Ok(self
            .inner
            .drift(&case_query(query_json)?)
            .to_json_with(&opts.knobs)
            .to_string())
    }
    #[pyo3(signature = (query_json, id="", labels=None, extra_json="{}"))]
    fn drift_html(
        &self,
        query_json: &str,
        id: &str,
        labels: Option<indexmap::IndexMap<String, String>>,
        extra_json: &str,
    ) -> PyResult<String> {
        Ok(openodd_coverage_view::case_plot::drift(
            &self.inner,
            &case_query(query_json)?,
            &case_options_with(id, None, true, false, labels, extra_json)?,
        ))
    }
}

/// The Wilson score interval of `failed` failures in `runs` runs.
#[pyfunction]
#[pyo3(signature = (failed, runs, z=crate::cell_flakiness::Z95))]
fn wilson_interval(failed: u64, runs: u64, z: f64) -> PyResult<(f64, f64)> {
    if failed > runs {
        return Err(PyValueError::new_err(format!(
            "{failed} failures in {runs} runs"
        )));
    }
    Ok(crate::cell_flakiness::wilson(failed, runs, z))
}

/// What a cell visited by `runs` runs, `failed` of them failed, is:
/// `flaky`, `failing`, `mixed`, `passing` or `too_few`.
#[pyfunction]
fn cell_status(
    runs: u64,
    failed: u64,
    min_runs: u64,
    low: f64,
    high: f64,
) -> PyResult<&'static str> {
    if failed > runs {
        return Err(PyValueError::new_err(format!(
            "{failed} failures in {runs} runs"
        )));
    }
    Ok(crate::cell_flakiness::status(runs, failed, min_runs, (low, high)).as_str())
}

/// A report from entries read elsewhere: `(name, buckets, target, cover_by,
/// {bucket: amount})` each -- what the sampler reads of coverage.
#[pyfunction]
#[allow(clippy::type_complexity)]
fn coverage_from_entries(
    entries: Vec<(
        String,
        Vec<String>,
        f64,
        String,
        indexmap::IndexMap<String, f64>,
    )>,
) -> CoverageReport {
    let mut report = crate::report::CoverageReport::default();
    for (name, buckets, target, cover_by, amounts) in entries {
        let mut e = crate::report::MergedEntry {
            name,
            group: String::new(),
            kind: String::new(),
            event: String::new(),
            text: String::new(),
            target,
            buckets,
            unit: String::new(),
            items: vec![],
            hits: Default::default(),
            runs: Default::default(),
            hit_by: Default::default(),
            out_of_range: Default::default(),
            samples: 0,
            ignored: 0,
            outside: vec![],
            exposure: Default::default(),
            cover_by: cover_by.clone(),
            min_stay: None,
            counted: Default::default(),
        };
        if cover_by == "hits" {
            e.hits = amounts
                .iter()
                .map(|(k, v)| (k.clone(), *v as i64))
                .collect();
        } else {
            e.exposure.insert(cover_by, Some(amounts));
        }
        report.runs = 1;
        report.entries.push(e);
    }
    CoverageReport { inner: report }
}

/// Merge coverage documents (a JSON list of the files' contents).
#[pyfunction]
fn merge_coverage(documents_json: &str) -> PyResult<CoverageReport> {
    let docs: Vec<serde_json::Value> =
        serde_json::from_str(documents_json).map_err(|e| PyValueError::new_err(e.to_string()))?;
    let mut inner = crate::report::merge_coverage(&docs).map_err(err)?;
    crate::flaky::assess(&mut inner, "report").map_err(err)?;
    Ok(CoverageReport { inner })
}

// ---------------------------------------------------------------------------
// Sampling
// ---------------------------------------------------------------------------

/// How a run sets an ODD attribute.
#[pyclass(frozen, module = "openodd._core")]
#[derive(Clone)]
struct Knob {
    inner: crate::sampler::Knob,
}

#[pymethods]
impl Knob {
    /// `values`: bucket label -> a value, or `(low, high)` to draw it from.
    #[new]
    #[pyo3(signature = (key, values=None, *, scale=1.0, offset=0.0, integer=false, range=None, limits=None))]
    fn new(
        key: String,
        values: Option<&Bound<'_, PyDict>>,
        scale: f64,
        offset: f64,
        integer: bool,
        range: Option<(f64, f64)>,
        limits: Option<(f64, f64)>,
    ) -> PyResult<Self> {
        let mut inner = crate::sampler::Knob::new(key);
        for (label, v) in values.into_iter().flat_map(|d| d.iter()) {
            let value = match v.extract::<(f64, f64)>() {
                Ok((low, high)) if !v.is_instance_of::<pyo3::types::PyString>() => {
                    crate::sampler::KnobValue::Range(low, high)
                }
                _ => crate::sampler::KnobValue::Value(to_value(&v)?),
            };
            inner.values.insert(label.str()?.to_string(), value);
        }
        inner.scale = scale;
        inner.offset = offset;
        inner.integer = integer;
        inner.range = range;
        inner.limits = limits;
        inner.check().map_err(err)?;
        Ok(Knob { inner })
    }

    /// `range` within what `limits` lets be written, in the attribute's unit.
    #[getter]
    fn reach(&self) -> Option<(f64, f64)> {
        self.inner.reach()
    }
}

/// One concrete case the sampler drew.
#[pyclass(frozen, module = "openodd._core")]
#[derive(Clone)]
struct Sample {
    inner: crate::sampler::Sample,
}

#[pymethods]
impl Sample {
    #[new]
    #[pyo3(signature = (index, overrides, buckets, values, situation=None))]
    fn new(
        index: usize,
        overrides: Vec<String>,
        buckets: Vec<(String, String)>,
        values: &Bound<'_, PyDict>,
        situation: Option<String>,
    ) -> PyResult<Self> {
        let mut vals = indexmap::IndexMap::new();
        for (k, v) in values.iter() {
            vals.insert(k.str()?.to_string(), to_value(&v)?);
        }
        Ok(Sample {
            inner: crate::sampler::Sample {
                index,
                overrides,
                buckets: buckets.into_iter().collect(),
                values: vals,
                situation,
            },
        })
    }
    #[getter]
    fn index(&self) -> usize {
        self.inner.index
    }
    #[getter]
    fn overrides(&self) -> Vec<String> {
        self.inner.overrides.clone()
    }
    #[getter]
    fn buckets(&self) -> Vec<(String, String)> {
        self.inner.buckets.clone().into_iter().collect()
    }
    #[getter]
    fn values(&self, py: Python<'_>) -> PyResult<Vec<(String, PyObject)>> {
        self.inner
            .values
            .iter()
            .map(|(k, v)| Ok((k.clone(), from_value(py, v)?)))
            .collect()
    }
    #[getter]
    fn situation(&self) -> Option<String> {
        self.inner.situation.clone()
    }
}

/// Draws concrete cases inside an ODD.
#[pyclass(module = "openodd._core")]
struct Sampler {
    inner: crate::sampler::Sampler,
}

#[pymethods]
impl Sampler {
    #[new]
    #[pyo3(signature = (odd, knobs, *, seed="0", strategy="uniform", coverage=None, max_tries=200, drawn=None, derive=None, weights=None, free=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        odd: &Odd,
        knobs: Vec<(String, Py<Knob>)>,
        seed: &str,
        strategy: &str,
        coverage: Option<Py<CoverageReport>>,
        max_tries: usize,
        drawn: Option<Vec<Py<Sample>>>,
        derive: Option<PyObject>,
        weights: Option<Vec<(String, f64)>>,
        free: Option<Vec<String>>,
    ) -> PyResult<Self> {
        let knobs: indexmap::IndexMap<String, crate::sampler::Knob> = knobs
            .into_iter()
            .map(|(k, v)| (k, v.borrow(py).inner.clone()))
            .collect();
        let drawn: Vec<crate::sampler::Sample> = drawn
            .unwrap_or_default()
            .iter()
            .map(|s| s.borrow(py).inner.clone())
            .collect();
        let coverage = coverage.map(|c| c.borrow(py).inner.clone());
        let strategy = crate::sampler::Strategy::parse(strategy).map_err(err)?;
        let mut inner = crate::sampler::Sampler::new(
            &odd.inner,
            &knobs,
            seed,
            strategy,
            coverage.as_ref(),
            max_tries,
            &drawn,
        )
        .map_err(err)?;
        if let Some(free) = free {
            inner = inner.with_free(&free).map_err(err)?;
        }
        if strategy == crate::sampler::Strategy::Weighted || weights.is_some() {
            let weights: indexmap::IndexMap<String, f64> =
                weights.unwrap_or_default().into_iter().collect();
            inner = inner.with_weights(&weights).map_err(err)?;
        }
        if let Some(derive) = derive {
            inner.derive = Some(std::sync::Arc::new(
                move |values: &mut crate::model::Values| {
                    Python::with_gil(|py| {
                        let result = (|| -> PyResult<()> {
                            let dict = PyDict::new(py);
                            for (k, v) in values.iter() {
                                dict.set_item(k, from_value(py, v)?)?;
                            }
                            let out = derive.call1(py, (dict,))?;
                            for (k, v) in out.bind(py).downcast::<PyDict>()?.iter() {
                                let v = to_value(&v)?;
                                values.insert(
                                    k.str()?.to_string(),
                                    if v == Value::Missing { Value::Open } else { v },
                                );
                            }
                            Ok(())
                        })();
                        if let Err(e) = result {
                            e.print(py);
                        }
                    })
                },
            ));
        }
        Ok(Sampler { inner })
    }
    #[getter]
    fn attributes(&self) -> Vec<String> {
        self.inner.attributes()
    }
    #[getter]
    fn coverage_amounts(&self) -> Vec<((String, String), f64)> {
        self.inner.coverage_amounts()
    }
    #[getter]
    fn situation_holes(&self) -> Vec<String> {
        self.inner.situation_holes()
    }
    #[getter]
    fn weights(&self) -> Vec<(String, f64)> {
        self.inner.weights()
    }
    #[getter]
    fn unreachable(&self) -> Vec<(String, String)> {
        self.inner.unreachable()
    }
    /// Warnings since the last call (situations given up on).
    fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.inner.warnings)
    }
    #[pyo3(signature = (index=0, situation=None))]
    fn draw(&mut self, index: usize, situation: Option<&str>) -> PyResult<Sample> {
        self.inner
            .draw(index, situation)
            .map(|inner| Sample { inner })
            .map_err(err)
    }
    fn sample(&mut self, count: usize) -> PyResult<Vec<Sample>> {
        Ok(self
            .inner
            .sample(count)
            .map_err(err)?
            .into_iter()
            .map(|inner| Sample { inner })
            .collect())
    }
    /// The normalized space of the drawn attributes.
    #[getter]
    fn space(&self) -> ParamSpace {
        ParamSpace {
            inner: crate::flaky::ParamSpace::of(&self.inner),
        }
    }
    /// *count* cases, `explore_fraction` of them the most unstable of `pool`
    /// candidates each (see `crate::flaky::search`).
    #[pyo3(signature = (model, count, *, explore_fraction=0.8, pool=16, coverage_depth=1))]
    fn search(
        &mut self,
        mut model: PyRefMut<'_, FlakinessModel>,
        count: usize,
        explore_fraction: f64,
        pool: usize,
        coverage_depth: usize,
    ) -> PyResult<Vec<(Sample, Option<MetricsTuple>)>> {
        Ok(crate::flaky::search(
            &mut self.inner,
            &mut model.inner,
            count,
            explore_fraction,
            pool,
            coverage_depth,
        )
        .map_err(err)?
        .into_iter()
        .map(|(inner, m)| (Sample { inner }, m.map(metrics_tuple)))
        .collect())
    }
}

// ---------------------------------------------------------------------------
// Flaky cases
// ---------------------------------------------------------------------------

type MetricsTuple = (f64, f64, f64, Option<f64>);

fn metrics_tuple(m: crate::flaky::Metrics) -> MetricsTuple {
    (
        m.pass_probability,
        m.flip_probability,
        m.instability_confidence,
        m.robustness_radius,
    )
}

/// One parameter: `("numeric", name, (low, high), None)` or
/// `("categorical", name, None, labels)`.
type DimTuple = (String, String, Option<(f64, f64)>, Option<Vec<String>>);

/// The normalized space of a case's parameters.
#[pyclass(frozen, module = "openodd._core")]
#[derive(Clone)]
struct ParamSpace {
    inner: crate::flaky::ParamSpace,
}

#[pymethods]
impl ParamSpace {
    #[new]
    fn new(dims: Vec<DimTuple>) -> PyResult<Self> {
        let mut out = Vec::with_capacity(dims.len());
        for (kind, name, range, labels) in dims {
            out.push(match (kind.as_str(), range, labels) {
                ("numeric", Some((low, high)), None) => {
                    crate::flaky::Dim::Numeric { name, low, high }
                }
                ("categorical", None, Some(labels)) => {
                    crate::flaky::Dim::Categorical { name, labels }
                }
                _ => {
                    return Err(PyValueError::new_err(format!(
                        "ParamSpace: {name} is numeric with a range or categorical with labels"
                    )))
                }
            });
        }
        let inner = crate::flaky::ParamSpace::new(out);
        inner.check().map_err(err)?;
        Ok(ParamSpace { inner })
    }
    #[getter]
    fn dims(&self) -> Vec<DimTuple> {
        self.inner
            .dims()
            .iter()
            .map(|d| match d {
                crate::flaky::Dim::Numeric { name, low, high } => {
                    ("numeric".into(), name.clone(), Some((*low, *high)), None)
                }
                crate::flaky::Dim::Categorical { name, labels } => (
                    "categorical".into(),
                    name.clone(),
                    None,
                    Some(labels.clone()),
                ),
            })
            .collect()
    }
    /// The space as a coverage file keeps it (JSON).
    fn to_json(&self) -> String {
        self.inner.to_json().to_string()
    }
    #[staticmethod]
    fn from_json(raw: &str) -> PyResult<Self> {
        let raw: serde_json::Value =
            serde_json::from_str(raw).map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(ParamSpace {
            inner: crate::flaky::ParamSpace::from_json(&raw).map_err(err)?,
        })
    }
    fn encode(&self, values: &Bound<'_, PyDict>) -> PyResult<Vec<f64>> {
        self.inner
            .encode(&to_values::<indexmap::IndexMap<String, Value>>(values)?)
            .map_err(err)
    }
}

/// A GP classifier of pass/fail, and the flakiness metrics it gives.
#[pyclass(module = "openodd._core")]
struct FlakinessModel {
    inner: crate::flaky::FlakinessModel,
}

#[pymethods]
impl FlakinessModel {
    #[new]
    #[pyo3(signature = (space, *, seed="0", threshold=0.1, epsilon=0.05, perturbations=32, draws=256, directions=16))]
    fn new(
        space: &ParamSpace,
        seed: &str,
        threshold: f64,
        epsilon: f64,
        perturbations: usize,
        draws: usize,
        directions: usize,
    ) -> PyResult<Self> {
        let config = crate::flaky::Config {
            threshold,
            epsilon,
            perturbations,
            draws,
            directions,
        };
        Ok(FlakinessModel {
            inner: crate::flaky::FlakinessModel::new(space.inner.clone(), config, seed)
                .map_err(err)?,
        })
    }
    fn observe(&mut self, values: &Bound<'_, PyDict>, passed: bool) -> PyResult<()> {
        self.inner
            .observe(
                &to_values::<indexmap::IndexMap<String, Value>>(values)?,
                passed,
            )
            .map_err(err)
    }
    fn metrics(&mut self, values: &Bound<'_, PyDict>) -> PyResult<MetricsTuple> {
        self.inner
            .metrics(&to_values::<indexmap::IndexMap<String, Value>>(values)?)
            .map(metrics_tuple)
            .map_err(err)
    }
    /// `(length scale per parameter, amplitude, log_evidence)` of the fitted classifier.
    fn kernel(&mut self) -> PyResult<(Vec<f64>, f64, f64)> {
        let c = self.inner.classifier().map_err(err)?;
        Ok((c.length_scales.clone(), c.amplitude, c.log_evidence))
    }
    fn ranking(&mut self) -> PyResult<Vec<(usize, MetricsTuple)>> {
        Ok(self
            .inner
            .ranking()
            .map_err(err)?
            .into_iter()
            .map(|(i, m)| (i, metrics_tuple(m)))
            .collect())
    }
}

/// Rules a backend derives settings with: conditional distributions (`crate::rules`).
#[pyclass(frozen, module = "openodd._core")]
#[derive(Clone)]
struct RuleSet {
    inner: crate::rules::RuleSet,
}

/// Where a rule file is: an `https://` URL, else a path.
fn rule_origin(location: &str) -> crate::rules::Origin {
    if location.starts_with("https://") || location.starts_with("http://") {
        crate::rules::Origin::Url(location.to_string())
    } else {
        crate::rules::Origin::File(PathBuf::from(location))
    }
}

/// Reads rule files: local and git ones itself, a URL through `fetch`.
fn with_fetch<T>(
    py: Python<'_>,
    fetch: Option<PyObject>,
    f: impl FnOnce(&mut dyn crate::rules::Fetch) -> crate::error::Result<T>,
) -> PyResult<T> {
    let mut url = |u: &str| -> crate::error::Result<String> {
        let Some(fetch) = &fetch else {
            return Err(Error::value(format!(
                "cannot read rules {u}: no way to fetch a URL was given"
            )));
        };
        fetch
            .call1(py, (u,))
            .and_then(|r| r.extract::<String>(py))
            .map_err(|e| Error::value(format!("cannot read rules {u}: {e}")))
    };
    let mut files = crate::rules::Files {
        url: Some(&mut url),
    };
    f(&mut files).map_err(err)
}

#[pymethods]
impl RuleSet {
    /// The rule set of a rule file's `text`; `source` names it in messages.
    /// With `base` (the file's path or URL), what it `extends` is read,
    /// relative to it; `fetch(url) -> str` reads an `https://` one.
    #[staticmethod]
    #[pyo3(signature = (text, source, base=None, fetch=None))]
    fn parse(
        py: Python<'_>,
        text: &str,
        source: &str,
        base: Option<&str>,
        fetch: Option<PyObject>,
    ) -> PyResult<Self> {
        let origin = base.map(rule_origin).unwrap_or(crate::rules::Origin::Text);
        let inner = with_fetch(py, fetch, |f| {
            crate::rules::RuleSet::parse_with(text, source, &origin, f)
        })?;
        Ok(RuleSet { inner })
    }

    /// The rule set of the file at `location` (a path or an `https://` URL)
    /// and the files it extends.
    #[staticmethod]
    #[pyo3(signature = (location, fetch=None))]
    fn load(py: Python<'_>, location: &str, fetch: Option<PyObject>) -> PyResult<Self> {
        let origin = rule_origin(location);
        let inner = with_fetch(py, fetch, |f| crate::rules::RuleSet::load(&origin, f))?;
        Ok(RuleSet { inner })
    }

    /// The file at `location`, and the files it extends, merged over this
    /// rule set: it need only name what it changes.
    #[pyo3(signature = (location, fetch=None))]
    fn load_over(&self, py: Python<'_>, location: &str, fetch: Option<PyObject>) -> PyResult<Self> {
        let origin = rule_origin(location);
        let inner = with_fetch(py, fetch, |f| self.inner.load_over(&origin, f))?;
        Ok(RuleSet { inner })
    }

    /// A rule file's `text`, and the files it extends, merged over this rule
    /// set; what it extends is read relative to `base`.
    #[pyo3(signature = (text, source, base=None, fetch=None))]
    fn parse_over(
        &self,
        py: Python<'_>,
        text: &str,
        source: &str,
        base: Option<&str>,
        fetch: Option<PyObject>,
    ) -> PyResult<Self> {
        let origin = base.map(rule_origin).unwrap_or(crate::rules::Origin::Text);
        let inner = with_fetch(py, fetch, |f| {
            self.inner.parse_over(text, source, &origin, f)
        })?;
        Ok(RuleSet { inner })
    }

    /// `added`'s nodes added to this rule set; nothing is replaced.
    fn extended(&self, added: &RuleSet) -> PyResult<RuleSet> {
        Ok(RuleSet {
            inner: self.inner.extended(&added.inner).map_err(err)?,
        })
    }

    /// The file at `location` (a path or URL), and the files it extends,
    /// added to this rule set and checked joined to it.
    #[pyo3(signature = (location, fetch=None))]
    fn load_extending(
        &self,
        py: Python<'_>,
        location: &str,
        fetch: Option<PyObject>,
    ) -> PyResult<Self> {
        let origin = rule_origin(location);
        let inner = with_fetch(py, fetch, |f| self.inner.load_extending(&origin, f))?;
        Ok(RuleSet { inner })
    }

    /// A rule file's `text` added to this rule set; what it extends is read
    /// relative to `base`.
    #[pyo3(signature = (text, source, base=None, fetch=None))]
    fn parse_extending(
        &self,
        py: Python<'_>,
        text: &str,
        source: &str,
        base: Option<&str>,
        fetch: Option<PyObject>,
    ) -> PyResult<Self> {
        let origin = base.map(rule_origin).unwrap_or(crate::rules::Origin::Text);
        let inner = with_fetch(py, fetch, |f| {
            self.inner.parse_extending(text, source, &origin, f)
        })?;
        Ok(RuleSet { inner })
    }

    /// This rule set with `over`'s rules merged over it.
    fn merged(&self, over: &RuleSet) -> PyResult<RuleSet> {
        Ok(RuleSet {
            inner: self.inner.merged(&over.inner).map_err(err)?,
        })
    }

    /// `(label, sha256)` of every file read.
    #[getter]
    fn files(&self) -> Vec<(String, String)> {
        self.inner
            .files
            .iter()
            .map(|f| (f.label.clone(), f.sha256.clone()))
            .collect()
    }

    #[getter]
    fn quantities(&self) -> Vec<String> {
        self.inner.quantities.keys().cloned().collect()
    }

    fn inputs(&self, quantity: &str) -> PyResult<Vec<String>> {
        Ok(self.inner.quantity(quantity).map_err(err)?.inputs())
    }

    /// Each categorical input's labels, in order: it is given as one.
    fn input_labels(&self) -> indexmap::IndexMap<String, Vec<String>> {
        self.inner.input_labels()
    }

    /// The inputs the file describes: name -> its default (`None`: none).
    fn input_defaults(&self) -> indexmap::IndexMap<String, Option<f64>> {
        self.inner
            .inputs
            .iter()
            .map(|(n, i)| (n.clone(), i.default))
            .collect()
    }

    #[getter]
    fn version(&self) -> i64 {
        self.inner.version
    }

    /// `(label, sha256)` of the taxonomy a version 3 set names.
    #[getter]
    fn taxonomy(&self) -> Option<(String, String)> {
        self.inner
            .taxonomy
            .as_ref()
            .map(|t| (t.label.clone(), t.sha256.clone()))
    }

    /// What the taxonomy a version 3 set names declares each concept to be,
    /// as a JSON object of `concept_json`s (`{}` for version 2): kept from
    /// when the set was read, so it needs no second read of the taxonomy.
    fn taxonomy_concepts_json(&self) -> String {
        let mut out = serde_json::Map::new();
        if let Some(t) = &self.inner.taxonomy {
            for (name, kind) in &t.concepts {
                let lits = t.literals.get(name).map(Vec::as_slice).unwrap_or(&[]);
                out.insert(name.clone(), concept_value(kind, lits));
            }
        }
        serde_json::Value::Object(out).to_string()
    }

    /// Input -> `(concept, unit)`, for the inputs that name a concept.
    fn input_concepts(&self) -> indexmap::IndexMap<String, (String, String)> {
        self.inner
            .inputs
            .iter()
            .filter_map(|(n, i)| {
                i.concept
                    .as_ref()
                    .map(|c| (n.clone(), (c.clone(), i.unit.clone())))
            })
            .collect()
    }

    fn unclassified_inputs(&self) -> Vec<String> {
        self.inner.unclassified_inputs()
    }

    /// A quantity's parts, in the order written.
    fn parts(&self, quantity: &str) -> PyResult<Vec<String>> {
        Ok(self
            .inner
            .quantity(quantity)
            .map_err(err)?
            .parts
            .iter()
            .map(|p| p.name.clone())
            .collect())
    }

    /// A part's inputs, in `at`'s order, each with its points.
    fn part_axes(&self, quantity: &str, part: &str) -> PyResult<Vec<(String, Vec<f64>)>> {
        let q = self.inner.quantity(quantity).map_err(err)?;
        let p = q.parts.iter().find(|p| p.name == part).ok_or_else(|| {
            PyValueError::new_err(format!("quantity '{quantity}' has no part '{part}'"))
        })?;
        Ok(p.axes
            .iter()
            .map(|a| (a.input.clone(), a.points.clone()))
            .collect())
    }

    /// A part's basis as JSON: its own, its quantity's or the file's;
    /// `{"kind": "unstated"}` when none says.
    fn basis(&self, quantity: &str, part: &str) -> PyResult<String> {
        let q = self.inner.quantity(quantity).map_err(err)?;
        if !q.parts.iter().any(|p| p.name == part) {
            return Err(PyValueError::new_err(format!(
                "quantity '{quantity}' has no part '{part}'"
            )));
        }
        Ok(match self.inner.basis_of(quantity, part) {
            Some(b) => b.to_json(),
            None => serde_json::json!({"kind": crate::rules::Basis::UNSTATED}),
        }
        .to_string())
    }

    fn source(&self, quantity: &str) -> PyResult<String> {
        Ok(self.inner.quantity(quantity).map_err(err)?.source.clone())
    }

    fn combine(&self, quantity: &str) -> PyResult<&'static str> {
        Ok(self.inner.quantity(quantity).map_err(err)?.combine.name())
    }

    /// `low`, `high`, `median` and `mean` at `inputs`.
    fn evaluate(
        &self,
        quantity: &str,
        inputs: indexmap::IndexMap<String, f64>,
        quantiles: indexmap::IndexMap<String, f64>,
    ) -> PyResult<indexmap::IndexMap<String, f64>> {
        Ok(self
            .inner
            .joined_at(quantity, &inputs, &quantiles)
            .map_err(err)?
            .summary())
    }

    /// The value at quantile `p` at `inputs`.
    fn quantile(
        &self,
        quantity: &str,
        inputs: indexmap::IndexMap<String, f64>,
        p: f64,
        quantiles: indexmap::IndexMap<String, f64>,
    ) -> PyResult<f64> {
        Ok(self
            .inner
            .joined_at(quantity, &inputs, &quantiles)
            .map_err(err)?
            .quantile(p))
    }

    /// The share of the mass at or below `x`, at `inputs`.
    fn cdf(
        &self,
        quantity: &str,
        inputs: indexmap::IndexMap<String, f64>,
        x: f64,
        quantiles: indexmap::IndexMap<String, f64>,
    ) -> PyResult<f64> {
        Ok(self
            .inner
            .joined_at(quantity, &inputs, &quantiles)
            .map_err(err)?
            .cdf(x))
    }

    /// Each part's distribution at `inputs`: (part, family, {parameter: value}).
    #[allow(clippy::type_complexity)]
    fn distributions(
        &self,
        quantity: &str,
        inputs: indexmap::IndexMap<String, f64>,
        quantiles: indexmap::IndexMap<String, f64>,
    ) -> PyResult<Vec<(String, &'static str, indexmap::IndexMap<String, f64>)>> {
        let joined = self
            .inner
            .joined_at(quantity, &inputs, &quantiles)
            .map_err(err)?;
        Ok(joined
            .parts
            .iter()
            .map(|(name, d)| {
                let family = d.family();
                let params = family
                    .params()
                    .iter()
                    .map(|p| p.to_string())
                    .zip(d.params())
                    .collect();
                (name.clone(), family.name(), params)
            })
            .collect())
    }

    fn check_inputs(&self, allowed: Vec<String>) -> PyResult<()> {
        self.inner.check_inputs(&allowed).map_err(err)
    }

    /// The quantities, each after those its parts read.
    fn order(&self) -> Vec<String> {
        self.inner.order().to_vec()
    }

    /// The quantities `quantity`'s parts read.
    fn upstream(&self, quantity: &str) -> PyResult<Vec<String>> {
        self.inner.upstream(quantity).map_err(err)
    }

    /// The inputs read that are not quantities.
    fn free_inputs(&self) -> Vec<String> {
        self.inner.free_inputs()
    }

    /// Every quantity's value, each at its own quantile.
    fn sample(
        &self,
        inputs: indexmap::IndexMap<String, f64>,
        quantiles: indexmap::IndexMap<String, f64>,
    ) -> PyResult<indexmap::IndexMap<String, f64>> {
        self.inner.sample(&inputs, &quantiles).map_err(err)
    }

    /// Per quantity some row observes with all it reads: (log-likelihood, rows).
    #[pyo3(signature = (rows, weights=None))]
    fn log_likelihood(
        &self,
        py: Python<'_>,
        rows: Vec<indexmap::IndexMap<String, f64>>,
        weights: Option<Vec<f64>>,
    ) -> PyResult<indexmap::IndexMap<String, (f64, usize)>> {
        py.allow_threads(|| self.inner.log_likelihood(&rows, weights.as_deref()))
            .map_err(err)
    }

    /// The maximum-likelihood fit to `rows` (`crate::rules_fit`); `fixed`
    /// holds values besides the rules' own `fixed`.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (rows, weights=None, quantities=None, max_iterations=1000, tolerance=1e-10, min_spread=1e-3, fixed=Vec::new(), data_files=Vec::new(), by=None, date=String::new()))]
    fn fit(
        &self,
        py: Python<'_>,
        rows: Vec<indexmap::IndexMap<String, f64>>,
        weights: Option<Vec<f64>>,
        quantities: Option<Vec<String>>,
        max_iterations: usize,
        tolerance: f64,
        min_spread: f64,
        fixed: Vec<String>,
        data_files: Vec<(String, String)>,
        by: Option<String>,
        date: String,
    ) -> PyResult<RuleFit> {
        let defaults = crate::rules_fit::FitOptions::default();
        let options = crate::rules_fit::FitOptions {
            quantities,
            max_iterations,
            tolerance,
            min_spread,
            fixed,
            data_files,
            by: by.unwrap_or(defaults.by),
            date,
        };
        let inner = py
            .allow_threads(|| self.inner.fit(&rows, weights.as_deref(), &options))
            .map_err(err)?;
        Ok(RuleFit { inner })
    }

    /// Per quantity some row gives with all it reads, how well these rules
    /// match `rows` (`crate::rules_fit::Calibration`, as a dict).
    #[pyo3(signature = (rows, weights=None))]
    fn calibration(
        &self,
        py: Python<'_>,
        rows: Vec<indexmap::IndexMap<String, f64>>,
        weights: Option<Vec<f64>>,
    ) -> PyResult<indexmap::IndexMap<String, PyObject>> {
        let out = py
            .allow_threads(|| self.inner.calibration(&rows, weights.as_deref()))
            .map_err(err)?;
        out.iter()
            .map(|(k, c)| Ok((k.clone(), calibration_dict(py, c)?)))
            .collect()
    }

    /// `rows` (name -> value as read) as a fit reads them, keeping the
    /// values these rules read (`crate::rules_fit::observations`): the rows
    /// as numbers, and each row's weight from the column `weight` names.
    #[pyo3(signature = (rows, weight=None))]
    #[allow(clippy::type_complexity)]
    fn observations(
        &self,
        rows: Vec<indexmap::IndexMap<String, Bound<'_, PyAny>>>,
        weight: Option<&str>,
    ) -> PyResult<(Vec<indexmap::IndexMap<String, f64>>, Option<Vec<f64>>)> {
        let cells: Vec<crate::rules_fit::Row> = rows
            .iter()
            .map(|row| row.iter().map(|(k, v)| (k.clone(), cell(v))).collect())
            .collect();
        let obs = crate::rules_fit::observations_labelled(
            &cells,
            &self.inner.data_names(),
            weight,
            &self.inner.input_labels(),
        )
        .map_err(err)?;
        let weights = obs.weights().map(<[f64]>::to_vec);
        Ok((obs.rows, weights))
    }
}

/// A `crate::rules_fit::Calibration` as a dict.
fn calibration_dict(py: Python<'_>, c: &crate::rules_fit::Calibration) -> PyResult<PyObject> {
    let d = PyDict::new(py);
    d.set_item("rows", c.rows)?;
    d.set_item("mean_log_likelihood", c.mean_log_likelihood)?;
    d.set_item("in_band", c.in_band)?;
    d.set_item("outside", c.outside)?;
    d.set_item("ks", c.ks)?;
    d.set_item("histogram", c.histogram.clone())?;
    Ok(d.into_any().unbind())
}

/// A value of a row of data, as `crate::rules_fit` reads it.
fn cell(v: &Bound<'_, PyAny>) -> crate::rules_fit::Cell {
    use crate::rules_fit::Cell;
    if v.is_none() {
        Cell::Missing
    } else if let Ok(b) = v.downcast::<pyo3::types::PyBool>() {
        // As the core writes a boolean literal (`true`), so it matches one.
        Cell::Other(if b.is_true() { "true" } else { "false" }.into())
    } else if let Ok(s) = v.extract::<String>() {
        Cell::Text(s)
    } else if let Ok(x) = v.extract::<f64>() {
        Cell::Number(x)
    } else {
        Cell::Other(v.repr().map_or_else(|_| "?".into(), |r| r.to_string()))
    }
}

/// The rows of a JSON data file, values as read, and the weight column it
/// names (`crate::rules_fit::json_rows`).
#[pyfunction]
fn json_rows(py: Python<'_>, text: &str) -> PyResult<(Vec<PyObject>, Option<String>)> {
    use crate::rules_fit::Cell;
    let (rows, weight) = crate::rules_fit::json_rows(text).map_err(err)?;
    let rows = rows
        .iter()
        .map(|row| {
            let d = PyDict::new(py);
            for (k, v) in row {
                match v {
                    Cell::Missing => d.set_item(k, py.None())?,
                    Cell::Number(x) => d.set_item(k, x)?,
                    Cell::Text(s) | Cell::Other(s) => d.set_item(k, s)?,
                }
            }
            Ok(d.into_any().unbind())
        })
        .collect::<PyResult<_>>()?;
    Ok((rows, weight))
}

/// A fit of rules to data (`crate::rules_fit::Fit`).
#[pyclass(frozen, module = "openodd._core")]
struct RuleFit {
    inner: crate::rules_fit::Fit,
}

#[pymethods]
impl RuleFit {
    /// The fitted rules.
    #[getter]
    fn rules(&self) -> RuleSet {
        RuleSet {
            inner: self.inner.rules.clone(),
        }
    }

    /// Per quantity fitted, its report as a dict (the fields of
    /// `crate::rules_fit::QuantityFit`, `parts` a list of dicts).
    #[getter]
    fn quantities(&self, py: Python<'_>) -> PyResult<Vec<PyObject>> {
        self.inner
            .quantities
            .iter()
            .map(|q| {
                let d = PyDict::new(py);
                d.set_item("name", &q.name)?;
                d.set_item("rows", q.rows)?;
                d.set_item("skipped", q.skipped)?;
                d.set_item("log_likelihood_before", q.log_likelihood_before)?;
                d.set_item("log_likelihood", q.log_likelihood)?;
                d.set_item("iterations", q.iterations)?;
                d.set_item("converged", q.converged)?;
                let parts = PyList::empty(py);
                for p in &q.parts {
                    let pd = PyDict::new(py);
                    pd.set_item("name", &p.name)?;
                    pd.set_item("points", p.points)?;
                    pd.set_item("points_with_data", p.points_with_data)?;
                    pd.set_item("estimated", p.estimated)?;
                    parts.append(pd)?;
                }
                d.set_item("parts", parts)?;
                d.set_item(
                    "calibration_before",
                    calibration_dict(py, &q.calibration_before)?,
                )?;
                d.set_item("calibration", calibration_dict(py, &q.calibration)?)?;
                Ok(d.into_any().unbind())
            })
            .collect()
    }

    /// The fitted parts as a rule file; with `extends`, one extending it.
    #[pyo3(signature = (extends=None))]
    fn text(&self, extends: Option<&str>) -> String {
        self.inner.text(extends)
    }
}

#[pymodule]
fn _core(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add("OpenOddError", py.get_type::<OpenOddError>())?;
    m.add("UnitError", py.get_type::<UnitError>())?;
    m.add("GitSourceError", py.get_type::<GitSourceError>())?;
    m.add("UNDECIDED", undecided(py)?)?;
    m.add("CACHE_ENV", crate::sources::CACHE_ENV)?;
    m.add("RDF_NAMESPACE", crate::rdf::NS)?;
    m.add("RDF_VOCABULARY", crate::rdf::VOCABULARY)?;
    m.add_class::<Undecided>()?;
    m.add_class::<Bucketing>()?;
    m.add_class::<Cells>()?;
    m.add("MISSING", crate::cells::MISSING)?;
    m.add("CELL_MIN_RUNS", crate::cell_flakiness::MIN_RUNS)?;
    m.add("CELL_BAND", crate::cell_flakiness::BAND)?;
    m.add("MAX_CELL_ROWS", crate::cell_flakiness::MAX_CELL_ROWS)?;
    m.add_class::<Condition>()?;
    m.add_class::<Attribute>()?;
    m.add_class::<Module>()?;
    m.add_class::<Odd>()?;
    m.add_class::<Units>()?;
    m.add_class::<MergedEntry>()?;
    m.add_class::<CoverageReport>()?;
    m.add_class::<CoverageView>()?;
    m.add_class::<CasePlot>()?;
    m.add_class::<Knob>()?;
    m.add_class::<Sample>()?;
    m.add_class::<Sampler>()?;
    m.add_class::<ParamSpace>()?;
    m.add_class::<FlakinessModel>()?;
    m.add_class::<RuleSet>()?;
    m.add_class::<RuleFit>()?;
    for f in [
        wrap_pyfunction!(is_in, m)?,
        wrap_pyfunction!(equals, m)?,
        wrap_pyfunction!(interval, m)?,
        wrap_pyfunction!(is_unknown, m)?,
        wrap_pyfunction!(all_of, m)?,
        wrap_pyfunction!(any_of, m)?,
        wrap_pyfunction!(module_holds, m)?,
        wrap_pyfunction!(load_binding, m)?,
        wrap_pyfunction!(load_file, m)?,
        wrap_pyfunction!(load_declared, m)?,
        wrap_pyfunction!(load_openodd, m)?,
        wrap_pyfunction!(load_archive, m)?,
        wrap_pyfunction!(archive_manifest, m)?,
        wrap_pyfunction!(convert, m)?,
        wrap_pyfunction!(normalize_unit, m)?,
        wrap_pyfunction!(unit_dimension, m)?,
        wrap_pyfunction!(value_label, m)?,
        wrap_pyfunction!(merge_coverage, m)?,
        wrap_pyfunction!(wilson_interval, m)?,
        wrap_pyfunction!(cell_status, m)?,
        wrap_pyfunction!(coverage_view_styles, m)?,
        wrap_pyfunction!(coverage_view_script, m)?,
        wrap_pyfunction!(coverage_view_page, m)?,
        wrap_pyfunction!(coverage_from_entries, m)?,
        wrap_pyfunction!(fetch, m)?,
        wrap_pyfunction!(cache_dir, m)?,
        wrap_pyfunction!(json_rows, m)?,
    ] {
        m.add_function(f)?;
    }
    Ok(())
}

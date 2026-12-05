use std::fmt;

use serde_json::Value;

use crate::routes::{PASSED_ON, REFUSAL_SHAPE, ROUTES};
use crate::shape::{Compound, Literal, Primitive, Shape};

/// One exported route pattern. A segment beginning with `:` accepts one nonempty path segment.
#[derive(Debug)]
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    pub feature: &'static str,
    pub answers: &'static [(u16, &'static Shape)],
    pub body: Option<&'static Shape>,
}

impl Route {
    pub fn answer(&self, status: u16) -> Option<&'static Shape> {
        self.answers
            .iter()
            .find(|(code, _)| *code == status)
            .map(|(_, shape)| *shape)
    }
}

fn matches_path(pattern: &str, path: &str) -> bool {
    let mut actual = path.split('/');
    for part in pattern.split('/') {
        let Some(candidate) = actual.next() else {
            return false;
        };
        if part != candidate && !(part.starts_with(':') && !candidate.is_empty()) {
            return false;
        }
    }
    actual.next().is_none()
}

fn path_without_query(path: &str) -> &str {
    path.split_once('?').map_or(path, |(path, _)| path)
}

/// Match a request as the contract runner does, including the GET fallback for HEAD.
pub fn route(method: &str, path: &str) -> Option<&'static Route> {
    let path = path_without_query(path);
    let find = |method: &str| {
        ROUTES.iter().find(|route| {
            route.method.eq_ignore_ascii_case(method) && matches_path(route.path, path)
        })
    };
    find(method).or_else(|| {
        if method.eq_ignore_ascii_case("HEAD") {
            find("GET")
        } else {
            None
        }
    })
}

#[derive(Debug)]
pub enum AnswerError {
    UnknownRoute {
        method: String,
        path: String,
    },
    UnexpectedStatus {
        route: &'static Route,
        status: u16,
    },
    ExpectedJson {
        route: &'static Route,
        content_type: String,
    },
    InvalidJson(serde_json::Error),
    Shape(ShapeError),
}

impl fmt::Display for AnswerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownRoute { method, path } => {
                write!(formatter, "{method} {path} has no exported shape")
            }
            Self::UnexpectedStatus { route, status } => write!(
                formatter,
                "{} {} has no shape for {status}",
                route.method, route.path
            ),
            Self::ExpectedJson {
                route,
                content_type,
            } => write!(
                formatter,
                "{} {} expected a JSON answer, got {content_type:?}",
                route.method, route.path
            ),
            Self::InvalidJson(error) => write!(formatter, "invalid JSON answer: {error}"),
            Self::Shape(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for AnswerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidJson(error) => Some(error),
            Self::Shape(error) => Some(error),
            _ => None,
        }
    }
}

/// The shape a route's answer must have, or None when the answer isn't checked.
fn answer_shape(
    method: &str,
    path: &str,
    status: u16,
    content_type: &str,
    empty: bool,
) -> Result<Option<&'static Shape>, AnswerError> {
    let path = path_without_query(path);
    let known = route(method, path);
    if known.is_none() && PASSED_ON.iter().any(|prefix| path.starts_with(prefix)) {
        return Ok(None);
    }
    let is_json = content_type.starts_with("application/json");
    if status >= 400 {
        if !is_json {
            return Ok(None);
        }
        return Ok(Some(
            known
                .and_then(|route| route.answer(status))
                .unwrap_or(REFUSAL_SHAPE),
        ));
    }
    let route = known.ok_or_else(|| AnswerError::UnknownRoute {
        method: method.to_owned(),
        path: path.to_owned(),
    })?;
    if method.eq_ignore_ascii_case("HEAD") && empty {
        return Ok(None);
    }
    let shape = route
        .answer(status)
        .ok_or(AnswerError::UnexpectedStatus { route, status })?;
    if matches!(shape, Shape::Primitive(Primitive::Bytes)) {
        return Ok(None);
    }
    if !is_json {
        return Err(AnswerError::ExpectedJson {
            route,
            content_type: content_type.to_owned(),
        });
    }
    Ok(Some(shape))
}

/// Validate a route's raw answer using the exported contract.
pub fn check_answer(
    method: &str,
    path: &str,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> Result<(), AnswerError> {
    let Some(shape) = answer_shape(method, path, status, content_type, body.is_empty())? else {
        return Ok(());
    };
    let value = serde_json::from_slice(body).map_err(AnswerError::InvalidJson)?;
    check_shape(shape, Some(&value)).map_err(AnswerError::Shape)
}

/// Where a route's answer, read from another service, may carry a value this box doesn't know
/// yet: one more of a closed set (a plan id, a state). Places are written from the answer's top:
/// `.plans` is its `plans` field, `[]` any item of a list, so `.subscriptions[].sandbox.state`.
/// Only a value of the right type outside its set counts; a missing field or another type still
/// refuses the whole answer.
#[derive(Debug, Clone, Copy)]
pub struct Lenient {
    /// The route, as `METHOD path` with its `:param` segments, like `GET kuvo/account/availability`.
    pub route: &'static str,
    /// Lists whose items holding an unknown value anywhere are left out, the others kept.
    pub left_out: &'static [&'static str],
    /// Closed sets whose unknown value becomes the given known one instead, or null for None.
    pub neutral: &'static [(&'static str, Option<&'static str>)],
}

/// Fit a JSON answer read from another service to the route's contract: drop the fields the
/// contract doesn't list, at any depth, then check the rest as `check_answer` does. A service
/// may add fields without breaking a box that doesn't know them yet; the fields the box knows
/// keep their types, and required ones stay required. Values the service adds to a closed set
/// are allowed only where `lenient` names the route and the place.
pub fn conform_answer(
    method: &str,
    path: &str,
    status: u16,
    value: &mut Value,
    lenient: &[Lenient],
) -> Result<(), AnswerError> {
    let Some(shape) = answer_shape(method, path, status, "application/json", false)? else {
        return Ok(());
    };
    let rules = route(method, path).filter(|_| status < 400).and_then(|route| {
        lenient.iter().find(|rule| {
            rule.route.split_once(' ').is_some_and(|(method, path)| {
                method == route.method && path == route.path
            })
        })
    });
    conform_at(shape, value, &mut String::new(), rules).map_err(AnswerError::Shape)
}

/// `check_shape`, after dropping the object fields the shape doesn't list. Of the alternatives
/// of a union, one the value already matches exactly wins; otherwise the first that fits once
/// its unlisted fields are dropped. So a union of objects where one alternative lists more of the
/// same fields than an earlier one (`{a}` or `{a, b?}`) would lose `b`: order such alternatives
/// widest first. The account routes' unions are an object or null, or sets of literals.
pub fn conform_shape(shape: &Shape, value: &mut Value) -> Result<(), ShapeError> {
    conform_at(shape, value, &mut String::new(), None)
}

/// `conform_shape` at `place` in the answer, with the route's lenient places.
fn conform_at(
    shape: &Shape,
    value: &mut Value,
    place: &mut String,
    rules: Option<&Lenient>,
) -> Result<(), ShapeError> {
    let error = match conform_value(shape, value, place, rules) {
        Err(error) if error.unknown => error,
        result => return result,
    };
    // Only a string of a set becomes another of it, never an object holding one.
    let neutral = rules.filter(|_| value.is_string()).and_then(|rules| {
        rules
            .neutral
            .iter()
            .find(|(at, _)| at == place)
            .map(|(_, known)| *known)
    });
    match neutral {
        Some(known) => {
            *value = known.map_or(Value::Null, Value::from);
            check_shape(shape, Some(value))
        }
        None => Err(error),
    }
}

fn conform_value(
    shape: &Shape,
    value: &mut Value,
    place: &mut String,
    rules: Option<&Lenient>,
) -> Result<(), ShapeError> {
    let Shape::Compound(compound) = shape else {
        return check_shape(shape, Some(value));
    };
    match compound {
        Compound::Literal(literal) => check_shape(shape, Some(value)).map_err(|error| {
            // A string where another string was expected: a value of a set it doesn't know.
            error.unknown_if(matches!(literal, Literal::String(_)) && value.is_string())
        }),
        Compound::List(child) => {
            let items = value
                .as_array_mut()
                .ok_or_else(|| ShapeError::new("must be an array"))?;
            let leaves_out = rules.is_some_and(|rules| rules.left_out.contains(&place.as_str()));
            let mark = place.len();
            place.push_str("[]");
            let mut found = Found::default();
            let mut kept = Vec::with_capacity(items.len());
            let mut rest = std::mem::take(items).into_iter().enumerate();
            for (index, mut item) in rest.by_ref() {
                let looking = match conform_at(child.shape(), &mut item, place, rules) {
                    Err(error) if error.unknown && leaves_out => continue,
                    Err(error) => found.add(error.at(format!("[{index}]"))),
                    Ok(()) => true,
                };
                kept.push(item);
                if !looking {
                    break;
                }
            }
            kept.extend(rest.map(|(_, item)| item));
            place.truncate(mark);
            *items = kept;
            found.result()
        }
        Compound::Map(child) => {
            let object = value
                .as_object_mut()
                .ok_or_else(|| ShapeError::new("must be an object"))?;
            let mark = place.len();
            place.push_str(".*");
            let mut found = Found::default();
            for (name, item) in object.iter_mut() {
                if let Err(error) = conform_at(child.shape(), item, place, rules)
                    && !found.add(error.at(format!(".{name}")))
                {
                    break;
                }
            }
            place.truncate(mark);
            found.result()
        }
        Compound::Object(fields) => {
            let object = value
                .as_object_mut()
                .ok_or_else(|| ShapeError::new("must be an object"))?;
            object.retain(|name, _| fields.0.iter().any(|field| field.name == name.as_str()));
            let mark = place.len();
            let mut found = Found::default();
            for field in fields.0.iter() {
                place.truncate(mark);
                place.push('.');
                place.push_str(&field.name);
                let result = match object.get_mut(field.name.as_ref()) {
                    Some(item) => conform_at(field.shape.shape(), item, place, rules),
                    None if field.optional => Ok(()),
                    None => Err(ShapeError::new("is missing")),
                };
                if let Err(error) = result
                    && !found.add(error.at(format!(".{}", field.name)))
                {
                    break;
                }
            }
            place.truncate(mark);
            found.result()
        }
        Compound::OneOf(choices) => {
            if choices
                .iter()
                .any(|choice| check_shape(choice.shape(), Some(value)).is_ok())
            {
                return Ok(());
            }
            let mut failures = Vec::new();
            for choice in choices.iter() {
                let mut candidate = value.clone();
                // The alternatives share the union's place: whether its value may become a
                // neutral one is decided once, for the union, by `conform_at`.
                match conform_value(choice.shape(), &mut candidate, place, rules) {
                    Ok(()) => {
                        *value = candidate;
                        return Ok(());
                    }
                    Err(error) => failures.push((kind(choice.shape()), error)),
                }
            }
            // Only the alternatives of the value's own kind say why it doesn't fit: of an object
            // or null, the object's reason. A value is unknown only if it is to each of them.
            let own = Kind::of(value);
            let fits = |kind: &Option<Kind>| kind.is_none_or(|kind| kind == own);
            if failures.iter().filter(|(kind, _)| fits(kind)).count() == 1 {
                let at = failures.iter().position(|(kind, _)| fits(kind));
                return Err(failures.swap_remove(at.unwrap_or_default()).1);
            }
            let unknown = failures.iter().any(|(kind, _)| fits(kind))
                && failures
                    .iter()
                    .all(|(kind, error)| !fits(kind) || error.unknown);
            let reasons: Vec<_> = failures.iter().map(|(_, error)| error.to_string()).collect();
            Err(ShapeError::new(format!(
                "matches none of its alternatives ({})",
                reasons.join("; ")
            ))
            .unknown_if(unknown))
        }
    }
}

/// The problem found in a value: the first that breaks its shape, else the first value it
/// doesn't know. A value it doesn't know may leave its list item out; a broken one never does.
#[derive(Default)]
struct Found(Option<ShapeError>);

impl Found {
    /// Whether to keep looking: only while every problem is a value it doesn't know.
    fn add(&mut self, error: ShapeError) -> bool {
        let broken = !error.unknown;
        if broken || self.0.is_none() {
            self.0 = Some(error);
        }
        !broken
    }

    fn result(self) -> Result<(), ShapeError> {
        self.0.map_or(Ok(()), Err)
    }
}

/// The JSON kind a shape takes, if one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

impl Kind {
    fn of(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(_) => Self::Bool,
            Value::Number(_) => Self::Number,
            Value::String(_) => Self::String,
            Value::Array(_) => Self::Array,
            Value::Object(_) => Self::Object,
        }
    }
}

fn kind(shape: &Shape) -> Option<Kind> {
    match shape {
        Shape::Primitive(Primitive::String) => Some(Kind::String),
        Shape::Primitive(Primitive::Number) => Some(Kind::Number),
        Shape::Primitive(Primitive::Bool) => Some(Kind::Bool),
        Shape::Primitive(Primitive::Null) => Some(Kind::Null),
        Shape::Primitive(Primitive::Any | Primitive::Bytes) => None,
        Shape::Compound(Compound::Literal(literal)) => Some(match literal {
            Literal::String(_) => Kind::String,
            Literal::Number(_) => Kind::Number,
            Literal::Bool(_) => Kind::Bool,
            Literal::Null => Kind::Null,
        }),
        Shape::Compound(Compound::List(_)) => Some(Kind::Array),
        Shape::Compound(Compound::Map(_) | Compound::Object(_)) => Some(Kind::Object),
        Shape::Compound(Compound::OneOf(choices)) => {
            let mut kinds = choices.iter().map(|choice| kind(choice.shape()));
            let first = kinds.next()??;
            kinds.all(|other| other == Some(first)).then_some(first)
        }
    }
}

#[derive(Debug)]
pub struct ShapeError {
    path: Vec<String>,
    reason: String,
    /// The value has the right type but isn't one of a closed set's values.
    unknown: bool,
}

impl ShapeError {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            path: Vec::new(),
            reason: reason.into(),
            unknown: false,
        }
    }

    fn unknown_if(mut self, unknown: bool) -> Self {
        self.unknown = unknown;
        self
    }

    fn at(mut self, part: String) -> Self {
        self.path.push(part);
        self
    }
}

impl fmt::Display for ShapeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("body")?;
        for part in self.path.iter().rev() {
            formatter.write_str(part)?;
        }
        write!(formatter, " {}", self.reason)
    }
}

impl std::error::Error for ShapeError {}

/// A missing value differs from a present JSON null, even for an open shape.
pub fn check_shape(shape: &Shape, value: Option<&Value>) -> Result<(), ShapeError> {
    let value = value.ok_or_else(|| ShapeError::new("is missing"))?;
    match shape {
        Shape::Primitive(kind) => {
            let matches = match kind {
                Primitive::String => value.is_string(),
                Primitive::Number => value.is_number(),
                Primitive::Bool => value.is_boolean(),
                Primitive::Null => value.is_null(),
                Primitive::Any => true,
                Primitive::Bytes => false,
            };
            matches
                .then_some(())
                .ok_or_else(|| ShapeError::new(format!("does not match {kind:?}")))
        }
        Shape::Compound(compound) => match compound {
            Compound::Literal(literal) => {
                let matches = match literal {
                    Literal::String(expected) => value.as_str() == Some(expected),
                    Literal::Number(expected) => value.as_f64() == Some(*expected),
                    Literal::Bool(expected) => value.as_bool() == Some(*expected),
                    Literal::Null => value.is_null(),
                };
                matches
                    .then_some(())
                    .ok_or_else(|| ShapeError::new(format!("does not match {literal:?}")))
            }
            Compound::List(child) => {
                let items = value
                    .as_array()
                    .ok_or_else(|| ShapeError::new("must be an array"))?;
                for (index, item) in items.iter().enumerate() {
                    check_shape(child.shape(), Some(item))
                        .map_err(|error| error.at(format!("[{index}]")))?;
                }
                Ok(())
            }
            Compound::Map(child) => {
                let object = value
                    .as_object()
                    .ok_or_else(|| ShapeError::new("must be an object"))?;
                for (name, item) in object {
                    check_shape(child.shape(), Some(item))
                        .map_err(|error| error.at(format!(".{name}")))?;
                }
                Ok(())
            }
            Compound::Object(fields) => {
                let object = value
                    .as_object()
                    .ok_or_else(|| ShapeError::new("must be an object"))?;
                for name in object.keys() {
                    if !fields.0.iter().any(|field| field.name == name.as_str()) {
                        return Err(
                            ShapeError::new("is an unexpected field").at(format!(".{name}"))
                        );
                    }
                }
                for field in fields.0.iter() {
                    let item = object.get(field.name.as_ref());
                    if item.is_some() || !field.optional {
                        check_shape(field.shape.shape(), item)
                            .map_err(|error| error.at(format!(".{}", field.name)))?;
                    }
                }
                Ok(())
            }
            Compound::OneOf(choices) => {
                let mut failures = Vec::new();
                for choice in choices.iter() {
                    match check_shape(choice.shape(), Some(value)) {
                        Ok(()) => return Ok(()),
                        Err(error) => failures.push(error),
                    }
                }
                // Each alternative already has an error at its first failing field.
                let reasons: Vec<_> = failures.iter().map(ToString::to_string).collect();
                Err(ShapeError::new(format!(
                    "matches none of its alternatives ({})",
                    reasons.join("; ")
                )))
            }
        },
    }
}

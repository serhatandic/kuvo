//! What a later Kuvo may add, put at every level of an answer, for the tests of what reads one: a
//! field, a word of a closed set, an alternative of a union. Beside the changed place an answer
//! says only what it must, so going through all of them stays quick, or (`whole`) all it can.
use serde_json::{Value, json};

use crate::shape::{Child, Compound, Literal, Primitive, Shape};

/// What `shape` says: only what it must, or (`whole`) all it can.
pub fn sample(shape: &Shape, whole: bool) -> Value {
    match shape {
        Shape::Primitive(Primitive::String) => json!("words"),
        Shape::Primitive(Primitive::Number) => json!(1),
        Shape::Primitive(Primitive::Bool) => json!(true),
        Shape::Primitive(Primitive::Any) => json!({"open": 1}),
        Shape::Primitive(Primitive::Null | Primitive::Bytes) => Value::Null,
        Shape::Compound(Compound::Literal(literal)) => match literal {
            Literal::String(word) => json!(word),
            Literal::Number(number) => json!(number),
            Literal::Bool(value) => json!(value),
            Literal::Null => Value::Null,
        },
        Shape::Compound(Compound::List(child)) => json!([sample(child.shape(), whole)]),
        Shape::Compound(Compound::Map(child)) => json!({"here": sample(child.shape(), whole)}),
        Shape::Compound(Compound::Object(fields)) => fields
            .0
            .iter()
            .filter(|field| whole || !field.optional)
            .map(|field| (field.name.to_string(), sample(field.shape.shape(), whole)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Shape::Compound(Compound::OneOf(choices)) => {
            choices.iter().map(|choice| sample(choice.shape(), whole)).find(|value| !value.is_null()).unwrap_or_default()
        }
    }
}

/// What a later Kuvo added: a field, a word of a closed set, an alternative of a union.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Added {
    Field,
    Word,
    Alternative,
}

/// An answer as today's Kuvo says it, the same with something added, and the steps to that.
pub struct Case {
    pub added: Added,
    pub steps: Vec<Step>,
    pub good: Value,
    pub later: Value,
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    /// A field, and whether the object can do without it.
    Field(&'static str, bool),
    /// The second of three.
    Item,
    Entry,
}

pub const LATER: &str = "fromLater";

pub(crate) fn object(shape: &Shape) -> bool {
    matches!(shape, Shape::Compound(Compound::Object(_)))
}

/// `shape` with something added, at every level of it, one at a time.
pub fn cases(shape: &'static Shape, whole: bool, see: &mut dyn FnMut(Case)) {
    let Shape::Compound(compound) = shape else { return };
    let good = sample(shape, whole);
    match compound {
        Compound::Literal(_) => {}
        Compound::List(child) => {
            let beside = sample(child.shape(), whole);
            within(child, whole, &mut |mut case| {
                case.steps.insert(0, Step::Item);
                case.good = json!([beside, case.good, beside]);
                case.later = json!([beside, case.later, beside]);
                see(case);
            });
        }
        Compound::Map(child) => {
            let beside = sample(child.shape(), whole);
            within(child, whole, &mut |mut case| {
                case.steps.insert(0, Step::Entry);
                case.good = json!({"a": beside, "b": case.good, "c": beside});
                case.later = json!({"a": beside, "b": case.later, "c": beside});
                see(case);
            });
        }
        Compound::Object(fields) => {
            let mut later = good.clone();
            later[LATER] = json!({"more": [1]});
            see(Case { added: Added::Field, steps: vec![], good: good.clone(), later });
            for field in fields.0.iter() {
                let std::borrow::Cow::Borrowed(name) = &field.name else { unreachable!("a generated shape") };
                within(&field.shape, whole, &mut |mut case| {
                    case.steps.insert(0, Step::Field(name, field.optional));
                    for value in [&mut case.good, &mut case.later] {
                        let mut around = good.clone();
                        around[*name] = value.take();
                        *value = around;
                    }
                    see(case);
                });
            }
        }
        Compound::OneOf(choices) => {
            for choice in choices.iter() {
                within(choice, whole, see);
            }
            let words = |choice: &Child| matches!(choice.shape(), Shape::Compound(Compound::Literal(Literal::String(_))));
            if choices.iter().any(words) {
                see(Case { added: Added::Word, steps: vec![], good: good.clone(), later: json!(LATER) });
            }
            if choices.iter().filter(|choice| object(choice.shape())).count() > 1 {
                let later = json!({"kind": LATER, "type": LATER, "state": LATER, "status": LATER, "id": LATER, "mode": LATER});
                see(Case { added: Added::Alternative, steps: vec![], good, later });
            }
        }
    }
}

fn within(child: &Child, whole: bool, see: &mut dyn FnMut(Case)) {
    let Child::Static(shape) = child else { unreachable!("a generated shape") };
    cases(shape, whole, see);
}

/// What a route answers when it's fine.
pub fn answer_of(method: &str, path: &str) -> &'static Shape {
    crate::route(method, path).and_then(|route| route.answer(200)).unwrap_or_else(|| panic!("{method} {path} says no answer"))
}

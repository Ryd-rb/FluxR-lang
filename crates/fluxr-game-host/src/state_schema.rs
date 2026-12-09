//! Explicit reference classification. Numeric equality never implies a handle.
use crate::{Fault, Result};
use fluxr::{game_api::Kind, structured::Value};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

pub const MAX_DEPTH: usize = 24;
pub const MAX_CELLS: usize = 65_536;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    Unit,
    Bool,
    I64,
    U64,
    F32,
    /// Generated FLX-013 kind marker, including uint bits in task signed cells.
    Handle(Kind),
    Record(Vec<Field>),
    List {
        item: Box<Shape>,
        max: usize,
    },
    Variant(Vec<Option<Box<Shape>>>),
    /// Unclassified native references cannot cross a restore boundary.
    UnsupportedReference,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub shape: Shape,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    pub id: String,
    pub shape: Shape,
}
fn bad() -> Fault {
    Fault::new(
        "state_schema",
        "checkpoint",
        "invalid, oversized or unclassified state",
    )
}
impl Schema {
    pub(crate) fn project_assets(
        &self,
        value: &Value,
        logical: &BTreeMap<u64, u64>,
    ) -> Result<Value> {
        self.validate(value)?;
        fn walk(s: &Shape, v: &Value, m: &BTreeMap<u64, u64>) -> Result<Value> {
            match (s, v) {
                (Shape::Handle(Kind::Asset), Value::U64(n)) => {
                    Ok(Value::U64(*m.get(n).ok_or_else(bad)?))
                }
                (Shape::Handle(Kind::Asset), Value::I64(n)) => {
                    Ok(Value::I64(*m.get(&(*n as u64)).ok_or_else(bad)? as i64))
                }
                (Shape::Record(fields), Value::Record(values)) => Ok(Value::Record(
                    fields
                        .iter()
                        .zip(values.iter())
                        .map(|(f, v)| walk(&f.shape, v, m))
                        .collect::<Result<Vec<_>>>()?
                        .into(),
                )),
                (Shape::List { item, .. }, Value::List(values)) => Ok(Value::List(Arc::new(
                    values
                        .iter()
                        .map(|v| walk(item, v, m))
                        .collect::<Result<Vec<_>>>()?,
                ))),
                (Shape::Variant(variants), Value::Variant(tag, Some(value))) => Ok(Value::Variant(
                    *tag,
                    Some(Arc::new(walk(
                        variants[*tag].as_ref().ok_or_else(bad)?,
                        value,
                        m,
                    )?)),
                )),
                _ => Ok(v.clone()),
            }
        }
        walk(&self.shape, value, logical)
    }
    pub(crate) fn validate_entity_paths(&self, value: &Value, paths: &[Vec<usize>]) -> Result<()> {
        fn walk(
            s: &Shape,
            v: &Value,
            path: &mut Vec<usize>,
            declared: &[Vec<usize>],
            marked: &mut std::collections::BTreeSet<Vec<usize>>,
        ) -> Result<()> {
            match (s, v) {
                (Shape::Handle(Kind::Entity), _) if !declared.contains(path) => {
                    return Err(crate::checkpoint::unsupported(
                        "entity marker absent from explicit state_entities paths",
                    ));
                }
                (Shape::Handle(Kind::Entity), _) => {
                    marked.insert(path.clone());
                }
                (Shape::Record(fields), Value::Record(values)) => {
                    for (i, (f, v)) in fields.iter().zip(values.iter()).enumerate() {
                        path.push(i);
                        walk(&f.shape, v, path, declared, marked)?;
                        path.pop();
                    }
                }
                (Shape::List { item, .. }, Value::List(values)) => {
                    for (i, v) in values.iter().enumerate() {
                        path.push(i);
                        walk(item, v, path, declared, marked)?;
                        path.pop();
                    }
                }
                (Shape::Variant(variants), Value::Variant(tag, Some(v))) => walk(
                    variants[*tag].as_ref().ok_or_else(bad)?,
                    v,
                    &mut vec![usize::MAX],
                    declared,
                    marked,
                )?,
                _ => (),
            }
            Ok(())
        }
        self.validate(value)?;
        let mut marked = std::collections::BTreeSet::new();
        walk(&self.shape, value, &mut vec![], paths, &mut marked)?;
        if marked != paths.iter().cloned().collect() {
            return Err(crate::checkpoint::unsupported(
                "explicit state_entities path lacks an entity schema marker",
            ));
        }
        Ok(())
    }
    pub fn matches_type(
        &self,
        doc: &fluxr::structured::SourceDocument,
        ty: &fluxr::structured::Type,
    ) -> Result<()> {
        self.fingerprint()?;
        if self.shape.matches_type(doc, ty, 0) {
            Ok(())
        } else {
            Err(bad())
        }
    }
    pub fn fingerprint(&self) -> Result<String> {
        fluxr::tasks::step::StateSchema {
            id: self.id.clone(),
            tag: 0,
            cells: 0,
        }
        .validate()
        .map_err(|_| bad())?;
        self.shape.check_descriptor(0, &mut 0)?;
        if self.id.is_empty() || self.id.len() > 96 {
            return Err(bad());
        }
        Ok(crate::digest(&serde_json::to_vec(self).map_err(|_| bad())?))
    }
    pub fn validate(&self, value: &Value) -> Result<()> {
        self.fingerprint()?;
        self.shape.visit(value, None, 0, &mut 0).map(|_| ())
    }
    pub fn remap(&self, value: &Value, handles: &BTreeMap<u64, u64>) -> Result<Value> {
        self.fingerprint()?;
        self.shape.visit(value, Some(handles), 0, &mut 0)
    }
}
impl Shape {
    fn matches_type(
        &self,
        doc: &fluxr::structured::SourceDocument,
        ty: &fluxr::structured::Type,
        depth: usize,
    ) -> bool {
        use fluxr::structured::Type;
        if depth > MAX_DEPTH {
            return false;
        }
        match (self, ty) {
            (Self::Unit, Type::Unit)
            | (Self::Bool, Type::Bool)
            | (Self::I64, Type::I64)
            | (Self::U64, Type::U64)
            | (Self::F32, Type::F32)
            | (Self::Handle(_), Type::U64)
            | (Self::Handle(_), Type::I64) => true,
            (Self::List { item, .. }, Type::List(ty)) => item.matches_type(doc, ty, depth + 1),
            (Self::Record(fields), Type::Record(name)) => doc
                .source
                .records
                .iter()
                .find(|r| &r.name == name)
                .is_some_and(|r| {
                    r.fields.len() == fields.len()
                        && r.fields.iter().zip(fields).all(|(a, b)| {
                            a.name == b.name && b.shape.matches_type(doc, &a.ty, depth + 1)
                        })
                }),
            (Self::Variant(variants), Type::Enum(name)) => doc
                .source
                .enums
                .iter()
                .find(|r| &r.name == name)
                .is_some_and(|r| {
                    r.variants.len() == variants.len()
                        && r.variants
                            .iter()
                            .zip(variants)
                            .all(|(a, b)| match (&a.payload, b) {
                                (None, None) => true,
                                (Some(t), Some(s)) => s.matches_type(doc, t, depth + 1),
                                _ => false,
                            })
                }),
            _ => false,
        }
    }
    fn check_descriptor(&self, depth: usize, cells: &mut usize) -> Result<()> {
        *cells += 1;
        if depth > MAX_DEPTH || *cells > 4096 {
            return Err(bad());
        }
        match self {
            Self::Record(fields) => {
                let mut names = std::collections::BTreeSet::new();
                for f in fields {
                    if f.name.is_empty() || f.name.len() > 64 || !names.insert(&f.name) {
                        return Err(bad());
                    }
                    f.shape.check_descriptor(depth + 1, cells)?;
                }
            }
            Self::List { item, max } => {
                if *max > MAX_CELLS {
                    return Err(bad());
                }
                item.check_descriptor(depth + 1, cells)?;
            }
            Self::Variant(variants) => {
                if variants.len() > 256 {
                    return Err(bad());
                }
                for v in variants.iter().flatten() {
                    v.check_descriptor(depth + 1, cells)?;
                }
            }
            Self::UnsupportedReference => return Err(bad()),
            _ => (),
        }
        Ok(())
    }
    fn visit(
        &self,
        value: &Value,
        map: Option<&BTreeMap<u64, u64>>,
        depth: usize,
        cells: &mut usize,
    ) -> Result<Value> {
        *cells += 1;
        if depth > MAX_DEPTH || *cells > MAX_CELLS {
            return Err(bad());
        }
        match (self, value) {
            (Self::Unit, Value::Unit)
            | (Self::Bool, Value::Bool(_))
            | (Self::I64, Value::I64(_))
            | (Self::U64, Value::U64(_)) => Ok(value.clone()),
            (Self::F32, Value::F32(bits)) if f32::from_bits(*bits).is_finite() => Ok(value.clone()),
            (Self::Handle(kind), Value::U64(n)) => Ok(Value::U64(remap(*kind, *n, map)?)),
            (Self::Handle(kind), Value::I64(n)) => {
                Ok(Value::I64(remap(*kind, *n as u64, map)? as i64))
            }
            (Self::Record(fields), Value::Record(values)) if fields.len() == values.len() => {
                Ok(Value::Record(
                    fields
                        .iter()
                        .zip(values.iter())
                        .map(|(f, v)| f.shape.visit(v, map, depth + 1, cells))
                        .collect::<Result<Vec<_>>>()?
                        .into(),
                ))
            }
            (Self::List { item, max }, Value::List(values)) if values.len() <= *max => {
                Ok(Value::List(Arc::new(
                    values
                        .iter()
                        .map(|v| item.visit(v, map, depth + 1, cells))
                        .collect::<Result<Vec<_>>>()?,
                )))
            }
            (Self::Variant(variants), Value::Variant(tag, payload)) => {
                let schema = variants.get(*tag).ok_or_else(bad)?;
                let payload = match (schema, payload) {
                    (None, None) => None,
                    (Some(s), Some(v)) => Some(Arc::new(s.visit(v, map, depth + 1, cells)?)),
                    _ => return Err(bad()),
                };
                Ok(Value::Variant(*tag, payload))
            }
            _ => Err(bad()),
        }
    }
}
fn remap(kind: Kind, token: u64, map: Option<&BTreeMap<u64, u64>>) -> Result<u64> {
    let valid =
        |n: u64| n >> 40 != 0 && ((n >> 32) & 255) == kind as u64 && ((n >> 16) & 65535) != 0;
    if !valid(token) {
        return Err(bad());
    }
    let result = match map {
        Some(m) => *m.get(&token).ok_or_else(bad)?,
        None => token,
    };
    if !valid(result) {
        return Err(bad());
    }
    Ok(result)
}

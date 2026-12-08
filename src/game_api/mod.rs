//! Generated scalar/list game ABI and a bounded stateful conformance provider.
//! Gameplay callbacks always address one captured staged world. The owner must
//! discard this view on any checked trap and publish the complete root once.
pub mod conformance;
pub mod counter_projection;
mod generated;
mod handles;
use crate::runtime::{Runtime, RuntimeError, Type, Value};
pub use generated::*;
pub use handles::{Arena, ArenaTransaction, Handle, Kind, Owner};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApiError {
    Shape,
    NonFinite,
    Oversized,
    ForeignWorld,
    ExpiredSession,
    WrongKind,
    StaleHandle,
    StaleResult,
    Exhausted,
    Busy,
    Incompatible,
    Permission,
    Unsupported,
}
impl ApiError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Shape => "game_shape",
            Self::NonFinite => "game_nonfinite",
            Self::Oversized => "game_oversized",
            Self::ForeignWorld => "game_foreign_world",
            Self::ExpiredSession => "game_expired_session",
            Self::WrongKind => "game_wrong_kind",
            Self::StaleHandle => "game_stale_handle",
            Self::StaleResult => "game_stale_result",
            Self::Exhausted => "game_exhausted",
            Self::Busy => "game_busy",
            Self::Incompatible => "game_incompatible",
            Self::Permission => "game_permission",
            Self::Unsupported => "game_unsupported",
        }
    }
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for ApiError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Snapshot,
    Transaction,
    Job,
}
#[derive(Clone, Debug)]
pub struct Field {
    pub ty: Type,
    pub handle: Option<Kind>,
    pub max: usize,
}
#[derive(Clone, Debug)]
pub struct ServiceDescriptor {
    pub name: &'static str,
    pub params: Vec<Field>,
    pub result: Field,
    pub effect: Effect,
    pub permission: &'static str,
}

/// Logical charges reported independently of allocator metadata/process RSS.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetainedMemory {
    pub logical_bytes: usize,
    pub external_bytes: usize,
    pub shared_immutable_bytes: usize,
    pub staged_bytes: usize,
    pub job_reservations: usize,
}

pub fn validate_field(field: &Field, value: &Value) -> Result<(), ApiError> {
    fn check(ty: &Type, value: &Value, max: usize) -> Result<(), ApiError> {
        match (ty, value) {
            (Type::U64, Value::U64(_)) | (Type::I64, Value::I64(_)) | (Type::Unit, Value::Unit) => {
                Ok(())
            }
            (Type::F32, Value::F32(bits)) => {
                if f32::from_bits(*bits).is_finite() {
                    Ok(())
                } else {
                    Err(ApiError::NonFinite)
                }
            }
            (Type::List(element), Value::List(items)) => {
                if items.len() > max {
                    return Err(ApiError::Oversized);
                }
                for item in items.iter() {
                    check(element, item, 0)?;
                }
                Ok(())
            }
            _ => Err(ApiError::Shape),
        }
    }
    check(&field.ty, value, field.max)
}

fn validate_handle_kind(token: u64, kind: Kind) -> Result<(), ApiError> {
    if token >> 40 == 0 || (token >> 16) & 65535 == 0 {
        return Err(ApiError::StaleHandle);
    }
    if (token >> 32) & 255 != kind as u64 {
        return Err(ApiError::WrongKind);
    }
    Ok(())
}

pub trait IntoWire {
    fn into_wire(self) -> Value;
}
pub trait FromWire: Sized {
    fn from_wire(value: Value) -> Result<Self, ApiError>;
}
macro_rules! scalar {
    ($rust:ty, $variant:ident) => {
        impl IntoWire for $rust {
            fn into_wire(self) -> Value {
                Value::$variant(self)
            }
        }
        impl FromWire for $rust {
            fn from_wire(value: Value) -> Result<Self, ApiError> {
                if let Value::$variant(v) = value {
                    Ok(v)
                } else {
                    Err(ApiError::Shape)
                }
            }
        }
    };
}
scalar!(u64, U64);
scalar!(i64, I64);
impl IntoWire for f32 {
    fn into_wire(self) -> Value {
        Value::F32(self.to_bits())
    }
}
impl FromWire for f32 {
    fn from_wire(value: Value) -> Result<Self, ApiError> {
        if let Value::F32(v) = value {
            Ok(Self::from_bits(v))
        } else {
            Err(ApiError::Shape)
        }
    }
}
impl IntoWire for Handle {
    fn into_wire(self) -> Value {
        Value::U64(self.to_wire())
    }
}
impl FromWire for Handle {
    fn from_wire(value: Value) -> Result<Self, ApiError> {
        u64::from_wire(value).map(Self::from_wire)
    }
}
impl IntoWire for () {
    fn into_wire(self) -> Value {
        Value::Unit
    }
}
impl FromWire for () {
    fn from_wire(value: Value) -> Result<Self, ApiError> {
        if value == Value::Unit {
            Ok(())
        } else {
            Err(ApiError::Shape)
        }
    }
}
impl<T: IntoWire> IntoWire for Vec<T> {
    fn into_wire(self) -> Value {
        Value::List(Arc::new(
            self.into_iter().map(IntoWire::into_wire).collect(),
        ))
    }
}
impl<T: FromWire> FromWire for Vec<T> {
    fn from_wire(value: Value) -> Result<Self, ApiError> {
        if let Value::List(items) = value {
            items.iter().cloned().map(T::from_wire).collect()
        } else {
            Err(ApiError::Shape)
        }
    }
}

/// A metered view over one staged root, never the active world coordinator.
pub struct Client<'a> {
    pub(crate) world: &'a mut conformance::MemoryService,
    remaining: usize,
}
impl<'a> Client<'a> {
    pub fn new(world: &'a mut conformance::MemoryService) -> Self {
        Self {
            world,
            remaining: 256,
        }
    }
    pub fn invoke(&mut self, name: &str, args: &[Value]) -> Result<Value, ApiError> {
        if self.remaining == 0 {
            return Err(ApiError::Busy);
        }
        self.remaining -= 1;
        let descriptor = descriptors()
            .into_iter()
            .find(|d| d.name == name)
            .ok_or(ApiError::Unsupported)?;
        self.world.invoke(&descriptor, args)
    }
}

/// Register generated signatures against one captured staging root. Do not bind
/// a shared live world here: runtime callbacks cannot roll back arbitrary effects.
/// Registry capacity errors require discarding this fresh runtime, because legacy
/// registration is intentionally immutable and has no bulk rollback primitive.
pub fn register_staged(
    runtime: &Runtime,
    staged: Arc<Mutex<conformance::MemoryService>>,
) -> Result<(), RuntimeError> {
    let remaining = Arc::new(Mutex::new(256usize));
    for descriptor in descriptors() {
        let world = Arc::clone(&staged);
        let budget = Arc::clone(&remaining);
        runtime.register_host(
            descriptor.name,
            descriptor.params.iter().map(|p| p.ty.clone()).collect(),
            descriptor.result.ty.clone(),
            move |args| {
                let fail = |e: ApiError| RuntimeError::new(e.code(), e.to_string());
                let mut remaining = budget.lock().map_err(|_| fail(ApiError::Busy))?;
                if *remaining == 0 {
                    return Err(fail(ApiError::Busy));
                }
                *remaining -= 1;
                drop(remaining);
                world
                    .lock()
                    .map_err(|_| fail(ApiError::Busy))?
                    .invoke(&descriptor, args)
                    .map_err(fail)
            },
        )?;
    }
    Ok(())
}

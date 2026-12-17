//! Typed, register-based control flow lowered from the checked VM instruction stream.
//! Whole invocations are speculative: a decline replays the original VM.
use super::compile::{Code, Op, Operand};
use super::*;

const MAX_EXPANDED_OPS: usize = 512;
const MAX_NATIVE_DEPTH: usize = 8;
pub(super) const MAX_LANES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    I64,
    U64,
    Bool,
    // The first lane holds the original host index (zero after a write).
    Record(usize),
}

impl Shape {
    fn for_type(ty: &Type, module: &Module) -> Option<Self> {
        match ty {
            Type::I64 => Some(Self::I64),
            Type::U64 => Some(Self::U64),
            Type::Bool => Some(Self::Bool),
            Type::Record(name) => {
                let fields = &module.records.get(name)?.fields;
                (fields.len() <= 4 && fields.iter().all(|field| field.ty == Type::I64))
                    .then_some(Self::Record(fields.len()))
            }
            _ => None,
        }
    }

    pub(super) fn lanes(self) -> usize {
        match self {
            Self::Record(fields) => fields + 1,
            _ => 1,
        }
    }

    fn pack(self, value: &Value, origin: usize, out: &mut [i64]) -> Option<()> {
        match (self, value) {
            (Self::I64, Value::I64(value)) => out[0] = *value,
            // Native lanes are raw 64-bit storage. Preserve the high bit while
            // retaining the unsigned tag in the checked boundary and Plan.
            (Self::U64, Value::U64(value)) => out[0] = *value as i64,
            (Self::Bool, Value::Bool(value)) => out[0] = i64::from(*value),
            (Self::Record(count), Value::Record(fields)) if count == fields.len() => {
                out[0] = origin as i64;
                for (value, lane) in fields.iter().zip(&mut out[1..]) {
                    let Value::I64(value) = value else {
                        return None;
                    };
                    *lane = *value;
                }
            }
            _ => return None,
        }
        Some(())
    }
}

pub(super) type Temp = usize;

#[derive(Debug)]
pub(super) enum Step {
    Const(i64),
    Input(usize),
    Load(usize),
    Store(usize, Temp),
    Update(usize, usize, Temp),
    Field(Temp, usize),
    Binary(Binary, Temp, Temp),
    UnsignedBinary(Binary, Temp, Temp),
    Call(usize, Vec<Temp>),
}

#[derive(Debug)]
pub(super) enum Exit {
    Return(Temp),
    Jump(usize),
    Branch(Temp, usize, usize),
}

#[derive(Debug)]
pub(super) struct Block {
    pub(super) fuel: u64,
    pub(super) cells: usize,
    // Arguments occupy the first temporary indices, before emitted steps.
    pub(super) params: Vec<Shape>,
    // A conditional consumes its condition, leaving the same stack on either
    // edge. Both successors therefore receive these typed temporaries.
    pub(super) arguments: Vec<Temp>,
    pub(super) steps: Vec<Step>,
    pub(super) exit: Exit,
}

#[derive(Debug)]
pub(super) struct Function {
    pub(super) slots: Vec<Shape>,
    pub(super) params: usize,
    pub(super) result: Shape,
    pub(super) blocks: Vec<Block>,
}

#[derive(Debug)]
pub(super) struct Plan {
    pub(super) entry: usize,
    pub(super) functions: Vec<Option<Function>>,
    pub(super) boundary: Boundary,
}

#[derive(Debug)]
pub(super) struct Boundary {
    pub(super) inputs: Vec<Shape>,
    pub(super) args: Vec<Shape>,
    pub(super) result: Shape,
    boundary_cells: usize,
    frames: usize,
    signed_io: bool,
    single_signed_record: bool,
    // One-block call graphs can have all their metering performed at admission.
    pub(super) fixed: Option<(u64, usize)>,
}

/// Admission for the JIT's fixed-bound scalar-register entry. This is derived
/// only after the JIT has selected its own conservative resource ceiling; it
/// does not alter the shared AOT boundary or its artifact identity.
#[cfg(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
))]
#[derive(Debug)]
pub(super) struct ScalarAdmission {
    inputs: usize,
    args: usize,
    fuel: u64,
    cells: usize,
    frames: usize,
}

#[cfg(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
))]
impl ScalarAdmission {
    #[inline]
    pub(super) fn pack(&self, call: &Invocation<'_>) -> Option<[i64; 4]> {
        if call.inputs.len() != self.inputs
            || call.arguments.len() != self.args
            || call.limits.frames < self.frames
            || call.limits.instructions < self.fuel
            || call.limits.cells < self.cells
        {
            return None;
        }
        let mut values = [0; 4];
        let (inputs, arguments) = values.split_at_mut(self.inputs);
        pack_signed(inputs, call.inputs)?;
        pack_signed(arguments, call.arguments)?;
        Some(values)
    }
}

/// A separate scalar admission for Boolean or unsigned boundary tags. Keeping
/// this apart from ScalarAdmission leaves the signed-only call's packing path
/// unchanged. Both use the same fixed register signature and resource ceiling.
#[cfg(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
))]
#[derive(Debug)]
pub(super) struct TaggedScalarAdmission {
    inputs: usize,
    args: usize,
    boolean_lanes: u8,
    unsigned_lanes: u8,
    boolean_result: bool,
    unsigned_result: bool,
    fuel: u64,
    cells: usize,
    frames: usize,
}

#[cfg(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
))]
impl TaggedScalarAdmission {
    pub(super) fn u64_binary_admission(&self) -> Option<U64BinaryAdmission> {
        (self.inputs == 0
            && self.args == 2
            && self.boolean_lanes == 0
            && self.unsigned_lanes == 3
            && !self.boolean_result
            && self.unsigned_result)
            .then_some(U64BinaryAdmission {
                boundary_cells: 0,
                frames: self.frames,
                fixed: Some((self.fuel, self.cells)),
            })
    }

    #[inline]
    pub(super) fn pack(&self, call: &Invocation<'_>) -> Option<[i64; 4]> {
        if call.inputs.len() != self.inputs
            || call.arguments.len() != self.args
            || call.limits.frames < self.frames
            || call.limits.instructions < self.fuel
            || call.limits.cells < self.cells
        {
            return None;
        }
        let mut values = [0; 4];
        // The admitted prefix contains at most four lanes. Iterate the two
        // slices directly so the hot loop has no chained-iterator state.
        let mut index = 0;
        for slice in [call.inputs, call.arguments] {
            for value in slice {
                values[index] = match (
                    self.boolean_lanes & (1 << index) != 0,
                    self.unsigned_lanes & (1 << index) != 0,
                    value,
                ) {
                    (false, false, Value::I64(value)) => *value,
                    (false, true, Value::U64(value)) => *value as i64,
                    (true, false, Value::Bool(value)) => i64::from(*value),
                    _ => return None,
                };
                index += 1;
            }
        }
        Some(values)
    }

    #[inline]
    pub(super) fn unpack(&self, value: i64) -> Value {
        if self.boolean_result {
            Value::Bool(value != 0)
        } else if self.unsigned_result {
            Value::U64(value as u64)
        } else {
            Value::I64(value)
        }
    }
}

#[derive(Clone, Copy)]
struct Work {
    expanded: usize,
    frames: usize,
    fixed: Option<(u64, usize)>,
}

impl Plan {
    pub(super) fn lower(module: &Module, entry: usize) -> Option<Self> {
        let plan = Self::lower_impl(module, entry, false)?;
        debug_assert!(plan.functions.iter().flatten().all(|function| {
            function
                .blocks
                .iter()
                .all(|block| block.params.is_empty() && block.arguments.is_empty())
        }));
        Some(plan)
    }

    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    pub(super) fn lower_jit(module: &Module, entry: usize) -> Option<Self> {
        Self::lower_impl(module, entry, true)
    }

    fn lower_impl(module: &Module, entry: usize, joins: bool) -> Option<Self> {
        let shape = |ty: &Type| Shape::for_type(ty, module);
        let inputs = module
            .interface
            .inputs
            .iter()
            .map(|b| shape(&b.ty))
            .collect::<Option<Vec<_>>>()?;
        let code = module.code.get(entry)?;
        let args = code.params.iter().map(shape).collect::<Option<Vec<_>>>()?;
        let result = shape(&code.result)?;
        let input_lanes = inputs
            .iter()
            .chain(&args)
            .map(|shape| shape.lanes())
            .sum::<usize>();
        if input_lanes > MAX_LANES {
            return None;
        }
        let mut functions: Vec<_> = (0..module.code.len()).map(|_| None).collect();
        let mut work = vec![None; functions.len()];
        let cost = lower_function(module, entry, &mut functions, &mut work, 1, joins)?;
        let signed_io =
            result == Shape::I64 && inputs.iter().chain(&args).all(|&shape| shape == Shape::I64);
        let single_signed_record = inputs.is_empty() && args == [Shape::Record(1), Shape::I64];
        Some(Self {
            entry,
            functions,
            boundary: Boundary {
                inputs,
                args,
                result,
                boundary_cells: input_lanes + result.lanes(),
                frames: cost.frames,
                signed_io,
                single_signed_record,
                fixed: cost.fixed,
            },
        })
    }

    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    pub(super) fn function(&self, index: usize) -> &Function {
        self.functions[index].as_ref().expect("lowered call target")
    }
}

impl Boundary {
    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    pub(super) fn u64_binary_admission(&self) -> Option<U64BinaryAdmission> {
        (self.inputs.is_empty()
            && self.args == [Shape::U64, Shape::U64]
            && self.result == Shape::U64)
            .then_some(U64BinaryAdmission {
                boundary_cells: self.boundary_cells,
                frames: self.frames,
                fixed: self.fixed,
            })
    }

    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    pub(super) fn scalar_admission(&self) -> Option<ScalarAdmission> {
        if !self.signed_io || self.inputs.len().checked_add(self.args.len())? > 4 {
            return None;
        }
        let (fuel, cells) = self.fixed?;
        Some(ScalarAdmission {
            inputs: self.inputs.len(),
            args: self.args.len(),
            fuel,
            cells: self.boundary_cells.checked_add(cells)?,
            frames: self.frames,
        })
    }

    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    pub(super) fn tagged_scalar_admission(&self) -> Option<TaggedScalarAdmission> {
        if self.signed_io
            || self.inputs.len().checked_add(self.args.len())? > 4
            || !matches!(self.result, Shape::I64 | Shape::U64 | Shape::Bool)
        {
            return None;
        }
        let mut boolean_lanes = 0;
        let mut unsigned_lanes = 0;
        for (index, shape) in self.inputs.iter().chain(&self.args).enumerate() {
            match shape {
                Shape::I64 => {}
                Shape::U64 => unsigned_lanes |= 1 << index,
                Shape::Bool => boolean_lanes |= 1 << index,
                Shape::Record(_) => return None,
            }
        }
        let (fuel, cells) = self.fixed?;
        Some(TaggedScalarAdmission {
            inputs: self.inputs.len(),
            args: self.args.len(),
            boolean_lanes,
            unsigned_lanes,
            boolean_result: self.result == Shape::Bool,
            unsigned_result: self.result == Shape::U64,
            fuel,
            cells: self.boundary_cells.checked_add(cells)?,
            frames: self.frames,
        })
    }

    #[cfg(all(
        feature = "typed-jit",
        target_arch = "x86_64",
        any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
    ))]
    pub(super) fn fits_lanes(&self, lanes: usize) -> bool {
        let output_lanes = self.result.lanes();
        output_lanes <= lanes && self.boundary_cells - output_lanes <= lanes
    }

    pub(super) fn run<const LANES: usize>(
        &self,
        call: &Invocation<'_>,
        kernel: impl FnOnce(&[i64; LANES], &mut [i64; LANES], u64, u64) -> u32,
    ) -> Option<Value> {
        if call.limits.frames < self.frames
            || call.inputs.len() != self.inputs.len()
            || call.arguments.len() != self.args.len()
        {
            return None;
        }
        let cells = call.limits.cells.checked_sub(self.boundary_cells)?;
        let fuel = call.limits.instructions;
        if let Some((need_fuel, need_cells)) = self.fixed
            && (fuel < need_fuel || cells < need_cells)
        {
            return None;
        }
        let mut raw = [0; LANES];
        let mut out = [0; LANES];
        if self.signed_io {
            let (inputs, arguments) = raw.split_at_mut(call.inputs.len());
            pack_signed(inputs, call.inputs)?;
            pack_signed(arguments, call.arguments)?;
            return (kernel(&raw, &mut out, fuel, cells as u64) == 0).then(|| Value::I64(out[0]));
        }
        if self.single_signed_record {
            let [Value::Record(fields), Value::I64(arg)] = call.arguments else {
                return None;
            };
            let [Value::I64(field)] = fields.as_ref() else {
                return None;
            };
            raw[..3].copy_from_slice(&[1, *field, *arg]);
        } else {
            let mut offset = 0;
            pack_values(&self.inputs, call.inputs, 1, &mut raw, &mut offset)?;
            pack_values(
                &self.args,
                call.arguments,
                call.inputs.len() + 1,
                &mut raw,
                &mut offset,
            )?;
        }
        if kernel(&raw, &mut out, fuel, cells as u64) != 0 {
            return None;
        }
        Some(match self.result {
            Shape::I64 => Value::I64(out[0]),
            Shape::U64 => Value::U64(out[0] as u64),
            Shape::Bool => Value::Bool(out[0] != 0),
            Shape::Record(fields) if out[0] == 0 => {
                Value::Record(out[1..=fields].iter().copied().map(Value::I64).collect())
            }
            Shape::Record(_) => {
                let index = usize::try_from(out[0]).ok()?.checked_sub(1)?;
                let original = if index < call.inputs.len() {
                    &call.inputs[index]
                } else {
                    call.arguments.get(index - call.inputs.len())?
                };
                let Value::Record(fields) = original else {
                    return None;
                };
                Value::Record(Arc::clone(fields))
            }
        })
    }
}

/// Resource admission copied from an already checked binary unsigned boundary.
/// Fixed scalar ceilings include boundary cells; metered entries subtract the
/// boundary cells before passing the remaining budget to generated code.
#[cfg(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
))]
pub(super) struct U64BinaryAdmission {
    boundary_cells: usize,
    frames: usize,
    fixed: Option<(u64, usize)>,
}

#[cfg(all(
    feature = "typed-jit",
    target_arch = "x86_64",
    any(target_os = "windows", all(target_os = "linux", target_env = "gnu"))
))]
impl U64BinaryAdmission {
    #[inline]
    pub(super) fn admit(&self, limits: Limits) -> Option<(u64, u64)> {
        if limits.frames < self.frames {
            return None;
        }
        let cells = limits.cells.checked_sub(self.boundary_cells)?;
        if let Some((fuel, needed_cells)) = self.fixed
            && (limits.instructions < fuel || cells < needed_cells)
        {
            return None;
        }
        Some((limits.instructions, cells as u64))
    }
}

#[inline]
fn pack_values(
    shapes: &[Shape],
    values: &[Value],
    origin: usize,
    raw: &mut [i64],
    offset: &mut usize,
) -> Option<()> {
    for (i, (&shape, value)) in shapes.iter().zip(values).enumerate() {
        shape.pack(value, origin + i, &mut raw[*offset..])?;
        *offset += shape.lanes();
    }
    Some(())
}

#[inline]
fn pack_signed(lanes: &mut [i64], values: &[Value]) -> Option<()> {
    for (lane, value) in lanes.iter_mut().zip(values) {
        let Value::I64(value) = value else {
            return None;
        };
        *lane = *value;
    }
    Some(())
}

#[cfg(test)]
#[test]
fn single_signed_record_admission() {
    let module =
        Module::compile_compact("v2 (rec R x:i64) (pub keep (s:R d:i64) R () (ret s))").unwrap();
    let plan = Plan::lower(&module, module.exports["keep"]).unwrap();
    let state: Arc<[Value]> = [Value::I64(-23)].into();
    let args = [Value::Record(state.clone()), Value::I64(i64::MIN)];
    let call = Invocation {
        export: "keep",
        inputs: &[],
        arguments: &args,
        limits: Limits {
            instructions: 2,
            cells: 8,
            frames: 1,
        },
    };
    let result = plan
        .boundary
        .run::<MAX_LANES>(&call, |raw, out, fuel, cells| {
            assert_eq!(&raw[..3], &[1, -23, i64::MIN]);
            assert!(raw[3..].iter().all(|&lane| lane == 0));
            assert_eq!((fuel, cells), (2, 3));
            out[..2].copy_from_slice(&raw[..2]);
            0
        });
    let Some(Value::Record(result)) = result else {
        panic!("valid record must reach the kernel");
    };
    assert!(Arc::ptr_eq(&result, &state));

    let reject = |call: Invocation<'_>| {
        assert!(
            plan.boundary
                .run::<MAX_LANES>(&call, |_, _, _, _| panic!(
                    "invalid call reached the kernel"
                ))
                .is_none()
        );
    };
    for first in [
        Value::I64(0),
        Value::Record([].into()),
        Value::Record([Value::Bool(false)].into()),
        Value::Record([Value::I64(0), Value::I64(1)].into()),
    ] {
        reject(Invocation {
            arguments: &[first, Value::I64(0)],
            ..call
        });
    }
    for arguments in [
        &args[..1],
        &[args[0].clone(), Value::Bool(true)],
        &[args[0].clone(), args[1].clone(), Value::I64(0)],
    ] {
        reject(Invocation { arguments, ..call });
    }
    reject(Invocation {
        inputs: &[Value::I64(0)],
        ..call
    });
    for limits in [
        Limits {
            instructions: 1,
            ..call.limits
        },
        Limits {
            cells: 7,
            ..call.limits
        },
        Limits {
            frames: 0,
            ..call.limits
        },
    ] {
        reject(Invocation { limits, ..call });
    }
}

fn lower_function(
    module: &Module,
    index: usize,
    functions: &mut [Option<Function>],
    work: &mut [Option<Work>],
    depth: usize,
    joins: bool,
) -> Option<Work> {
    if depth > MAX_NATIVE_DEPTH {
        return None;
    }
    if let Some(cost) = work[index] {
        return (depth + cost.frames - 1 <= MAX_NATIVE_DEPTH).then_some(cost);
    }
    let code = &module.code[index];
    if code.instruction_count > MAX_EXPANDED_OPS {
        return None;
    }
    let slots = code
        .slot_types
        .iter()
        .map(|ty| Shape::for_type(ty, module))
        .collect::<Option<Vec<_>>>()?;
    if slots.iter().map(|shape| shape.lanes()).sum::<usize>() > MAX_LANES {
        return None;
    }
    let result = Shape::for_type(&code.result, module)?;
    let blocks = blocks(code, module, &slots, result, joins)?;
    let mut cost = Work {
        expanded: code.instruction_count,
        frames: 1,
        fixed: (blocks.len() == 1).then(|| (blocks[0].fuel, blocks[0].cells)),
    };
    for block in &blocks {
        for step in &block.steps {
            if let Step::Call(callee, _) = step {
                let nested = lower_function(module, *callee, functions, work, depth + 1, joins)?;
                cost.expanded += nested.expanded;
                if cost.expanded > MAX_EXPANDED_OPS {
                    return None;
                }
                cost.frames = cost.frames.max(nested.frames + 1);
                cost.fixed = cost
                    .fixed
                    .zip(nested.fixed)
                    .map(|((fuel, cells), (nf, nc))| (fuel + nf, cells + nc));
            }
        }
    }
    work[index] = Some(cost);
    functions[index] = Some(Function {
        slots,
        params: code.params.len(),
        result,
        blocks,
    });
    Some(cost)
}

fn blocks(
    code: &Code,
    module: &Module,
    slots: &[Shape],
    result: Shape,
    joins: bool,
) -> Option<Vec<Block>> {
    let end = code.ops.len();
    let mut starts = vec![0, end];
    for (pc, inst) in code.ops.iter().enumerate() {
        match inst.op {
            Op::Jump(to) | Op::JumpTrue(to) | Op::JumpFalse(to) => {
                if to >= end {
                    return None;
                }
                starts.extend([to, pc + 1]);
            }
            Op::Return => starts.push(pc + 1),
            _ => {}
        }
    }
    starts.sort_unstable();
    starts.dedup();
    let block_at = |pc| {
        starts
            .binary_search(&pc)
            .ok()
            .filter(|&i| i + 1 < starts.len())
    };
    let mut incoming = vec![None; starts.len() - 1];
    incoming[0] = Some(Vec::new());
    starts
        .windows(2)
        .enumerate()
        .map(|(index, pcs)| {
            // Source short-circuit joins are forward edges. Loops may target
            // an earlier block only with the already established stack shape.
            // Unreachable blocks retain the old empty-stack admission.
            let params = incoming[index].get_or_insert_with(Vec::new).clone();
            let mut builder = BlockBuilder {
                steps: Vec::new(),
                types: params.clone(),
                stack: (0..params.len()).collect(),
                module,
                slots,
            };
            let mut fuel = 0;
            // Entering the first block from a backedge does not enter a new frame.
            let mut cells = 0;
            let mut exit = None;
            for inst in &code.ops[pcs[0]..pcs[1]] {
                fuel += inst.fuel;
                let shape = match &inst.op {
                    Op::Operand(value) => {
                        let temp = builder.operand(value)?;
                        builder.stack.push(temp);
                        continue;
                    }
                    Op::Store(slot) => {
                        let value = builder.pop(slots[*slot])?;
                        builder.emit(Step::Store(*slot, value), slots[*slot]);
                        continue;
                    }
                    Op::StoreField(slot, field) => {
                        let Shape::Record(fields) = slots[*slot] else {
                            return None;
                        };
                        let value = builder.pop(Shape::I64)?;
                        cells += fields;
                        builder.emit(Step::Update(*slot, *field, value), slots[*slot]);
                        continue;
                    }
                    Op::Field(field) => {
                        let record = builder.stack.pop()?;
                        let Shape::Record(fields) = builder.types[record] else {
                            return None;
                        };
                        if *field >= fields {
                            return None;
                        }
                        (Step::Field(record, *field), Shape::I64)
                    }
                    Op::Unary(Unary::Not) => {
                        // Boolean lanes are always 0 or 1. Reuse typed equality
                        // with false and keep the original unary fuel charge.
                        let value = builder.pop(Shape::Bool)?;
                        let zero = builder.emit(Step::Const(0), Shape::Bool);
                        builder.binary(Binary::Eq, value, zero)?
                    }
                    Op::Binary(kind) => {
                        let right = builder.stack.pop()?;
                        let left = builder.stack.pop()?;
                        builder.binary(*kind, left, right)?
                    }
                    Op::BinaryOperands(kind, left, right) => {
                        let left = builder.operand(left)?;
                        let right = builder.operand(right)?;
                        builder.binary(*kind, left, right)?
                    }
                    Op::Call(callee) => {
                        let target = &module.code[*callee];
                        let mut args = Vec::with_capacity(target.params.len());
                        for ty in target.params.iter().rev() {
                            args.push(builder.pop(Shape::for_type(ty, module)?)?);
                        }
                        args.reverse();
                        (
                            Step::Call(*callee, args),
                            Shape::for_type(&target.result, module)?,
                        )
                    }
                    Op::Return => {
                        exit = Some(Exit::Return(builder.pop(result)?));
                        break;
                    }
                    Op::Jump(to) => {
                        exit = Some(Exit::Jump(block_at(*to)?));
                        break;
                    }
                    Op::JumpFalse(to) | Op::JumpTrue(to) => {
                        let condition = builder.pop(Shape::Bool)?;
                        let target = block_at(*to)?;
                        let next = block_at(pcs[1])?;
                        let (yes, no) = if matches!(inst.op, Op::JumpTrue(_)) {
                            (target, next)
                        } else {
                            (next, target)
                        };
                        exit = Some(Exit::Branch(condition, yes, no));
                        break;
                    }
                    _ => return None,
                };
                let temp = builder.emit(shape.0, shape.1);
                builder.stack.push(temp);
            }
            if !builder.stack.is_empty() && (!joins || matches!(exit, Some(Exit::Return(_)))) {
                return None;
            }
            let exit = match exit {
                Some(exit) => exit,
                None => Exit::Jump(block_at(starts[index + 1])?),
            };
            let outgoing: Vec<_> = builder
                .stack
                .iter()
                .map(|&temp| builder.types[temp])
                .collect();
            match exit {
                Exit::Jump(target) => verify_join(&mut incoming[target], &outgoing)?,
                Exit::Branch(_, yes, no) => {
                    verify_join(&mut incoming[yes], &outgoing)?;
                    verify_join(&mut incoming[no], &outgoing)?;
                }
                Exit::Return(_) => {}
            }
            Some(Block {
                fuel,
                cells,
                params,
                arguments: builder.stack,
                steps: builder.steps,
                exit,
            })
        })
        .collect::<Option<Vec<_>>>()
        .map(|mut blocks| {
            // Use a dedicated entry block so loops targeting instruction zero
            // cannot repeatedly charge frame setup.
            if blocks.len() == 1 && matches!(blocks[0].exit, Exit::Return(_)) {
                blocks[0].cells += code.slots + 1;
            } else {
                blocks.iter_mut().for_each(|block| match &mut block.exit {
                    Exit::Jump(target) => *target += 1,
                    Exit::Branch(_, yes, no) => {
                        *yes += 1;
                        *no += 1;
                    }
                    Exit::Return(_) => {}
                });
                blocks.insert(
                    0,
                    Block {
                        fuel: 0,
                        cells: code.slots + 1,
                        params: Vec::new(),
                        arguments: Vec::new(),
                        steps: Vec::new(),
                        exit: Exit::Jump(1),
                    },
                );
            }
            blocks
        })
}

/// Verify every edge, including backedges and constant/dead alternatives.
/// Shape equality distinguishes signed, unsigned and Boolean lanes. Records
/// lack nominal identity in Shape and cannot cross an edge in this subset.
fn verify_join(incoming: &mut Option<Vec<Shape>>, outgoing: &[Shape]) -> Option<()> {
    if outgoing
        .iter()
        .any(|shape| matches!(shape, Shape::Record(_)))
        || outgoing.iter().map(|shape| shape.lanes()).sum::<usize>() > MAX_LANES
    {
        return None;
    }
    match incoming {
        Some(expected) if expected != outgoing => None,
        Some(_) => Some(()),
        None => {
            *incoming = Some(outgoing.to_vec());
            Some(())
        }
    }
}

#[cfg(test)]
#[test]
fn block_arguments_require_matching_arity_types_and_bounded_lanes() {
    let mut incoming = None;
    let shape = [Shape::Bool, Shape::I64, Shape::U64];
    assert_eq!(verify_join(&mut incoming, &shape), Some(()));
    assert_eq!(verify_join(&mut incoming, &shape), Some(()));
    assert!(verify_join(&mut incoming, &shape[..2]).is_none());
    assert!(verify_join(&mut incoming, &[Shape::Bool, Shape::U64, Shape::U64]).is_none());
    assert!(verify_join(&mut incoming, &[Shape::I64, Shape::I64, Shape::U64]).is_none());
    assert!(verify_join(&mut None, &[Shape::Bool; MAX_LANES + 1]).is_none());
    assert!(verify_join(&mut None, &[Shape::Record(4); 7]).is_none());
    assert!(verify_join(&mut None, &[Shape::Record(1)]).is_none());
    assert_eq!(verify_join(&mut None, &[Shape::Bool; MAX_LANES]), Some(()));
    // A block already entered with an empty stack rejects a carrying backedge.
    assert!(verify_join(&mut Some(Vec::new()), &[Shape::Bool]).is_none());
}

struct BlockBuilder<'a> {
    steps: Vec<Step>,
    types: Vec<Shape>,
    stack: Vec<Temp>,
    module: &'a Module,
    slots: &'a [Shape],
}

impl BlockBuilder<'_> {
    fn emit(&mut self, step: Step, shape: Shape) -> Temp {
        let temp = self.types.len();
        self.steps.push(step);
        self.types.push(shape);
        temp
    }

    fn pop(&mut self, shape: Shape) -> Option<Temp> {
        let temp = self.stack.pop()?;
        (self.types[temp] == shape).then_some(temp)
    }

    fn operand(&mut self, operand: &Operand) -> Option<Temp> {
        let (step, shape) = match operand {
            Operand::Const(Value::I64(value)) => (Step::Const(*value), Shape::I64),
            Operand::Const(Value::U64(value)) => (Step::Const(*value as i64), Shape::U64),
            Operand::Const(Value::Bool(value)) => (Step::Const(i64::from(*value)), Shape::Bool),
            Operand::Input(index) => (
                Step::Input(*index),
                Shape::for_type(&self.module.interface.inputs[*index].ty, self.module)?,
            ),
            Operand::Local(slot) => (Step::Load(*slot), self.slots[*slot]),
            Operand::LocalField(slot, field) => {
                let record = self.emit(Step::Load(*slot), self.slots[*slot]);
                (Step::Field(record, *field), Shape::I64)
            }
            _ => return None,
        };
        Some(self.emit(step, shape))
    }

    fn binary(&self, kind: Binary, left: Temp, right: Temp) -> Option<(Step, Shape)> {
        use Binary::*;
        let left_type = self.types[left];
        if left_type != self.types[right] {
            return None;
        }
        let result = match (kind, left_type) {
            (Add | Sub | Mul | Div | Rem, Shape::I64) => Shape::I64,
            (Add | Sub | Mul | Div | Rem, Shape::U64) => Shape::U64,
            (Eq, Shape::I64 | Shape::U64 | Shape::Bool) | (Lt | Le, Shape::I64 | Shape::U64) => {
                Shape::Bool
            }
            _ => return None,
        };
        let step = if left_type == Shape::U64 {
            Step::UnsignedBinary(kind, left, right)
        } else {
            Step::Binary(kind, left, right)
        };
        Some((step, result))
    }
}

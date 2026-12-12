//! One conservative fusion body, sharing normal Plan resource admission and
//! executable-page/unwind ownership. The host proves the exact source rule.
use super::*;

pub(in crate::structured) struct U64AddPipeline {
    admission: [U64BinaryAdmission; 2],
    page: RegisteredPage,
}

impl U64AddPipeline {
    pub(in crate::structured) fn compile(module: &Module, stages: [usize; 2]) -> Option<Self> {
        let a = Plan::lower(module, stages[0])?;
        let b = Plan::lower(module, stages[1])?;
        // Fixed, independently admitted source budgets for each original row.
        a.boundary.fixed?;
        b.boundary.fixed?;
        let admission = [
            a.boundary.u64_binary_admission()?,
            b.boundary.u64_binary_admission()?,
        ];
        #[cfg(target_os = "windows")]
        let call_conv = CallConv::WindowsFastcall;
        #[cfg(target_os = "linux")]
        let call_conv = CallConv::SystemV;
        let mut signature = ir::Signature::new(call_conv);
        signature
            .params
            .extend(std::iter::repeat_n(ir::AbiParam::new(types::I64), 5));
        signature.returns.push(ir::AbiParam::new(types::I64));
        let mut context = Context::for_function(ir::Function::with_name_signature(
            ir::UserFuncName::default(),
            signature,
        ));
        let mut frontend = FunctionBuilderContext::new();
        let target = target()?;
        emit(
            FunctionBuilder::new(&mut context.func, &mut frontend),
            target.frontend_config(),
        );
        Some(Self {
            admission,
            page: publish(&mut context, target, 4096)?,
        })
    }

    pub(in crate::structured) fn code_bytes(&self) -> usize {
        self.page.code_bytes()
    }

    pub(in crate::structured) fn run(
        &self,
        x: &[u64],
        y: &[u64],
        z: &[u64],
        output: &mut [u64],
        limits: [super::super::Limits; 2],
    ) -> Option<bool> {
        let n = x.len();
        if n != y.len() || n != z.len() || n != output.len() || n > super::super::MAX_BATCH_ROWS {
            return None;
        }
        self.admission[0].admit(limits[0])?;
        self.admission[1].admit(limits[1])?;
        type Entry =
            unsafe extern "system" fn(*const u64, *const u64, *const u64, *mut u64, usize) -> u64;
        // SAFETY: Exactly this ABI was emitted and the registered immutable RX
        // page owns the code throughout the call. Equal-length initialized
        // inputs and exclusive private output remain live; row bounds precede
        // every access. MAX_BATCH_ROWS bounds byte offsets. Both adds guard
        // unsigned overflow before storage. The body retains no pointers and
        // makes no calls. A decline is replayed with stage-major error order.
        let success = unsafe {
            let entry: Entry = std::mem::transmute(self.page.entry());
            entry(x.as_ptr(), y.as_ptr(), z.as_ptr(), output.as_mut_ptr(), n)
        };
        Some(success == 1)
    }
}

fn emit(mut builder: FunctionBuilder<'_>, config: TargetFrontendConfig) {
    let start = builder.create_block();
    builder.append_block_params_for_function_params(start);
    builder.switch_to_block(start);
    let args = builder.block_params(start).to_vec();
    let header = builder.create_block();
    let row = builder.create_block();
    let second = builder.create_block();
    let store = builder.create_block();
    let fail = builder.create_block();
    let done = builder.create_block();
    let index = builder.declare_var(types::I64);
    let zero = builder.ins().iconst(types::I64, 0);
    builder.def_var(index, zero);
    builder.ins().jump(header, &[]);
    builder.switch_to_block(header);
    let i = builder.use_var(index);
    let more = builder.ins().icmp(IntCC::UnsignedLessThan, i, args[4]);
    builder.ins().brif(more, row, &[], done, &[]);
    builder.switch_to_block(row);
    let offset = builder.ins().ishl_imm_s(i, 3);
    let mut load = |pointer| {
        let address = builder.ins().iadd(pointer, offset);
        builder
            .ins()
            .load(types::I64, ir::MemFlagsData::trusted(), address, 0)
    };
    let x = load(args[0]);
    let y = load(args[1]);
    let z = load(args[2]);
    let intermediate = builder.ins().iadd(x, y);
    let overflow = builder.ins().icmp(IntCC::UnsignedLessThan, intermediate, x);
    builder.ins().brif(overflow, fail, &[], second, &[]);
    builder.switch_to_block(second);
    let result = builder.ins().iadd(intermediate, z);
    let overflow = builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, result, intermediate);
    builder.ins().brif(overflow, fail, &[], store, &[]);
    builder.switch_to_block(store);
    let output = builder.ins().iadd(args[3], offset);
    builder
        .ins()
        .store(ir::MemFlagsData::trusted(), result, output, 0);
    let next = builder.ins().iadd_imm_s(i, 1);
    builder.def_var(index, next);
    builder.ins().jump(header, &[]);
    builder.switch_to_block(done);
    let one = builder.ins().iconst(types::I64, 1);
    builder.ins().return_(&[one]);
    builder.switch_to_block(fail);
    builder.ins().return_(&[zero]);
    builder.seal_all_blocks();
    builder.finalize(config);
}

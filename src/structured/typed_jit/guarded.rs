//! Detached exact-division code; never enters the permanent module cache.
use super::*;

pub(in super::super) struct Division {
    admission: U64BinaryAdmission,
    page: RegisteredPage,
}

impl Division {
    pub(in super::super) fn compile(
        module: &Module,
        function: usize,
        divisor: u64,
        cap: usize,
    ) -> Option<Self> {
        if !divisor.is_power_of_two() || !super::super::guarded::exact_division(module, function) {
            return None;
        }
        let plan = Plan::lower_jit(module, function)?;
        // This direct-return entry contains no meters: reserve the entire
        // original successful path, including every boundary cell, first.
        plan.boundary.fixed?;
        let admission = plan.boundary.u64_binary_admission()?;
        #[cfg(target_os = "windows")]
        let convention = CallConv::WindowsFastcall;
        #[cfg(target_os = "linux")]
        let convention = CallConv::SystemV;
        let mut signature = ir::Signature::new(convention);
        signature.params.push(ir::AbiParam::new(types::I64));
        signature.returns.push(ir::AbiParam::new(types::I64));
        let mut context = Context::for_function(ir::Function::with_name_signature(
            ir::UserFuncName::default(),
            signature,
        ));
        let target = target()?;
        let mut frontend = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        let x = builder.block_params(entry)[0];
        let result = builder
            .ins()
            .ushr_imm_u(x, i64::from(divisor.trailing_zeros()));
        builder.ins().return_(&[result]);
        builder.seal_all_blocks();
        builder.finalize(target.frontend_config());
        let page = publish(&mut context, target, cap)?;
        Some(Self { admission, page })
    }

    pub(in super::super) fn code_bytes(&self) -> usize {
        self.page.code_bytes()
    }

    #[inline]
    pub(in super::super) fn run(&self, x: u64, limits: super::super::Limits) -> Option<u64> {
        self.admission.admit(limits)?;
        type Entry = unsafe extern "system" fn(u64) -> u64;
        // SAFETY: this exact ABI was emitted above. The host has checked the
        // complete module/export/pin/divisor key before entry and admission
        // reserves the original pure operation's complete successful budget.
        // The borrowed registered RX owner outlives entry; no pointers escape.
        Some(unsafe {
            let entry: Entry = std::mem::transmute(self.page.entry());
            entry(x)
        })
    }
}

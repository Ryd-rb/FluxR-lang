//! Runtime admission of a development preview at a frame boundary.
use super::*;

pub(super) struct PreviewFrame<'a> {
    pub program: &'a mut Program,
    pub state: &'a Value,
    pub labels: &'a [String],
    pub font: Option<&'a Font>,
    pub mixer: Option<&'a mut Mixer>,
    pub meshes: &'a mut mesh::Catalog,
    pub geometry_key: &'a mut super::super::frame_plan::GeometryKey,
}
pub(super) fn compile(base: &Module, source: &str) -> Result<Module> {
    let candidate = Module::compile_compact(source)?;
    if !base.same_interface(&candidate)
        || candidate.host_requirements()? != base.host_requirements()?
    {
        return Err("preview changes the checked module interface".into());
    }
    Ok(candidate)
}
impl PreviewFrame<'_> {
    #[cfg(test)]
    pub fn apply(&mut self, source: &str, input: Option<&Value>) -> Result<Arc<Vec<Value>>> {
        let candidate = compile(&self.program.module, source)?;
        self.admit(candidate, input, &Default::default())
    }
    pub fn admit(
        &mut self,
        candidate: Module,
        input: Option<&Value>,
        fence: &crate::native_preview_worker::Fence,
    ) -> Result<Arc<Vec<Value>>> {
        fence.check().map_err(|p| p.message)?;
        let program = &mut self.program;
        let state = self.state;
        let input = input.ok_or("waiting for first committed frame")?;
        let next = candidate.run(Invocation {
            export: "app_frame",
            arguments: &[state.clone(), Value::clone(input)],
            inputs: &[],
            limits: program.frame_limits,
        })?;
        let Value::Record(fields) = next else {
            return Err("invalid preview frame".into());
        };
        let [_, Value::List(draws), mix, Value::I64(_), rest @ ..] = fields.as_ref() else {
            return Err("invalid preview frame".into());
        };
        let geometry = match rest {
            [] if !program.scene_geometry => None,
            [Value::List(key)]
                if program.scene_geometry
                    && key.len() <= 16
                    && key.iter().all(|v| matches!(v, Value::I64(_))) =>
            {
                let g = candidate.run(Invocation {
                    export: "app_geometry",
                    arguments: &[Value::List(key.clone())],
                    inputs: &[],
                    limits: Limits {
                        cells: 18_000_000,
                        ..GEOMETRY_LIMITS
                    },
                })?;
                Some(Geometry::load(&g, &self.meshes.textures)?)
            }
            _ => return Err("invalid preview geometry key".into()),
        };
        audio::prepare(self.mixer.as_deref_mut(), Mix::from_value(mix)?)?;
        let mut presentation =
            canvas::prepare(draws, self.labels, self.font, self.meshes, geometry)?;
        fence.commit().map_err(|p| p.message)?;
        presentation.publish();
        let draws = draws.clone();
        program.module = candidate;
        if program.scene_geometry {
            *self.geometry_key = None;
        }
        Ok(draws)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_admits_checked_frame_without_advancing_state_or_publishing_bad_draws() {
        let source="v2 (rec Mix levels:[i64] cues:[i64]) (rec Frame state:i64 draws:[i64] audio:Mix marker:i64)
                 (pub app_frame (s:i64 input:i64) Frame = (new Frame (+ s 1) (list i64) (new Mix (list i64) (list i64)) input))";
        let mut program = Program {
            module: Module::compile_compact(source).unwrap(),
            workspace: Workspace::default(),
            context: Rc::new(RefCell::new(Context::default())),
            keyboard: false,
            clock: false,
            samples: 1,
            scene_geometry: false,
            frame_limits: Limits::default(),
        };
        let state = Value::I64(40);
        let input = Value::I64(17);
        let mut meshes = mesh::Catalog::new(vec![], Geometry::default(), vec![]);
        let mut key = None;
        let mut preview = PreviewFrame {
            program: &mut program,
            state: &state,
            labels: &[],
            font: None,
            mixer: None,
            meshes: &mut meshes,
            geometry_key: &mut key,
        };
        let cancelled = crate::native_preview_worker::Fence::default();
        cancelled.cancel();
        let same = compile(&preview.program.module, source).unwrap();
        assert!(preview.admit(same, Some(&input), &cancelled).is_err());
        let good = source.replace("(+ s 1)", "(+ s 2)");
        assert!(preview.apply(&good, Some(&input)).unwrap().is_empty());
        let newer = source.replace("(+ s 1)", "(+ s 3)");
        assert!(preview.apply(&newer, Some(&input)).unwrap().is_empty());
        let bad = source.replace("(list i64) (new Mix", "(list i64 123) (new Mix");
        assert!(preview.apply(&bad, Some(&input)).is_err());
        let Value::Record(frame) = preview
            .program
            .invoke("app_frame", &[state.clone(), input])
            .unwrap()
        else {
            panic!("expected frame")
        };
        assert_eq!(frame[0], Value::I64(43));
        assert_eq!(state, Value::I64(40));
    }
}

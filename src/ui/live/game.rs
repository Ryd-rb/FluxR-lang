//! A checked 2D application owns its typed simulation state and all drawing commands.
use super::*;
use crate::structured::{SourceDocument, Type, Value as Vm};
use crate::ui::language::CheckedUiProgram;

#[derive(Default, Clone, Copy, PartialEq)]
pub struct FrameInput {
    pub dt: f32,
    pub width: f32,
    pub height: f32,
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub left_x: f32,
    pub left_y: f32,
    pub right_x: f32,
    pub right_y: f32,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub mouse_down: bool,
    pub space: bool,
    pub shift: bool,
    pub pad_a: bool,
    pub pad_b: bool,
    pub right_trigger: bool,
    pub left_trigger: bool,
    pub mouse_active: bool,
}
impl FrameInput {
    fn value(self) -> Vm {
        let numbers = [
            self.dt,
            self.width,
            self.height,
            self.mouse_x,
            self.mouse_y,
            self.left_x,
            self.left_y,
            self.right_x,
            self.right_y,
        ];
        let buttons = [
            self.up,
            self.down,
            self.left,
            self.right,
            self.mouse_down,
            self.space,
            self.shift,
            self.pad_a,
            self.pad_b,
            self.right_trigger,
            self.left_trigger,
            self.mouse_active,
        ];
        Vm::Record(
            numbers
                .into_iter()
                .map(|n| Vm::F32(n.to_bits()))
                .chain(buttons.into_iter().map(Vm::Bool))
                .collect(),
        )
    }
}

pub(super) struct GameState {
    state: Vm,
    hud: Value,
    key: Option<i64>,
    keyed: bool,
    smooth: bool,
}

fn check_exports(program: &CheckedUiProgram) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for (name, signature) in program.signatures() {
        if name == "game_test" || name.starts_with("game_test_") {
            ensure!(names.len() < 64, "at most 64 checked 2D test exports");
            ensure!(
                signature.0.is_empty() && signature.1 == Type::Bool,
                "invalid test signature for {name}"
            );
            names.push(name.clone());
        }
    }
    Ok(names)
}

fn validate(source: &str, program: &CheckedUiProgram) -> Result<()> {
    use Type::{Bool, Enum, F32, I64, List, Record, U64};
    let state = Record("State".into());
    let input = Record("Input".into());
    let sig = program.signatures();
    for (name, args, ret) in [
        ("game_init", vec![], state.clone()),
        (
            "game_step",
            vec![state.clone(), input.clone()],
            state.clone(),
        ),
        (
            "game_draw",
            vec![state.clone(), input],
            List(Box::new(Enum("Draw".into()))),
        ),
        ("game_ui", vec![state.clone()], U64),
        ("game_action", vec![state.clone(), U64], state.clone()),
    ] {
        ensure!(
            sig.get(name) == Some(&(args, ret)),
            "incorrect or missing 2D export {name}"
        );
    }
    if let Some(s) = sig.get("game_ui_key") {
        ensure!(s == &(vec![state], I64), "invalid game_ui_key signature");
    }
    if let Some(signature) = sig.get("game_draw_smooth") {
        ensure!(
            signature
                == &(
                    vec![Record("State".into()), Record("Input".into()), F32],
                    List(Box::new(Enum("Draw".into())))
                ),
            "invalid game_draw_smooth signature"
        );
    }
    check_exports(program)?;
    let src = SourceDocument::parse(source)?.source;
    let input = src
        .records
        .iter()
        .find(|r| r.name == "Input")
        .context("missing Input record")?;
    let floats = [
        "dt", "width", "height", "mouse_x", "mouse_y", "left_x", "left_y", "right_x", "right_y",
    ];
    let buttons = [
        "up",
        "down",
        "left",
        "right",
        "mouse_down",
        "space",
        "shift",
        "pad_a",
        "pad_b",
        "right_trigger",
        "left_trigger",
        "mouse_active",
    ];
    let expected = floats
        .into_iter()
        .map(|n| (n, F32))
        .chain(buttons.into_iter().map(|n| (n, Bool)));
    ensure!(
        input
            .fields
            .iter()
            .map(|f| (f.name.as_str(), f.ty.clone()))
            .eq(expected),
        "incorrect 2D Input fields or ordering"
    );
    let draw = src
        .enums
        .iter()
        .find(|e| e.name == "Draw")
        .context("missing Draw enum")?;
    let names = ["Clear", "Line", "Circle", "Disc", "Triangle", "Text"];
    ensure!(
        draw.variants.iter().map(|v| v.name.as_str()).eq(names),
        "incorrect Draw variants or ordering"
    );
    ensure!(draw.variants[0].payload == Some(I64), "Clear needs RGB int");
    for (v, mut types) in draw.variants[1..].iter().zip([
        vec![F32; 5],
        vec![F32; 3],
        vec![F32; 3],
        vec![F32; 6],
        vec![F32, F32, F32, List(Box::new(U64))],
    ]) {
        types.push(I64);
        let Some(Record(name)) = &v.payload else {
            bail!("{} needs a record", v.name)
        };
        let r = src
            .records
            .iter()
            .find(|r| &r.name == name)
            .context("missing shape record")?;
        ensure!(
            r.fields.iter().map(|f| &f.ty).eq(&types),
            "invalid {} fields",
            v.name
        );
    }
    Ok(())
}

impl LiveUi {
    pub fn start_game(&mut self) -> Result<()> {
        ensure!(self.game.is_none(), "game already running");
        let root = self.doc.root_id().to_owned();
        let binding = self.bindings.get_mut(&root).expect("root binding");
        validate(&binding.source, &binding.program)?;
        let state = binding.program.run_typed("game_init", &[])?;
        let keyed = binding.program.signatures().contains_key("game_ui_key");
        let mut game = GameState {
            state: state.clone(),
            hud: Value::Null,
            key: None,
            keyed,
            smooth: binding
                .program
                .signatures()
                .contains_key("game_draw_smooth"),
        };
        self.publish_game(&mut game, state)?;
        self.game = Some(game);
        Ok(())
    }
    fn publish_game(&mut self, g: &mut GameState, state: Vm) -> Result<Option<ChangeSet>> {
        let binding = self
            .bindings
            .get_mut(self.doc.root_id())
            .expect("root binding");
        let key = if g.keyed {
            let Vm::I64(k) = binding
                .program
                .run_typed("game_ui_key", std::slice::from_ref(&state))?
            else {
                bail!("invalid game_ui_key")
            };
            Some(k)
        } else {
            None
        };
        let mut changes = None;
        if key.is_none() || key != g.key {
            let hud = binding
                .program
                .run_json_result("game_ui", std::slice::from_ref(&state))?;
            if hud != g.hud {
                let edits: Vec<Edit> = serde_json::from_value(hud.clone())
                    .context("game_ui must return an edit array")?;
                changes = Some(self.apply(EditBatch {
                    expected_revision: self.doc.revision(),
                    edits,
                })?);
                g.hud = hud;
            }
        }
        g.state = state;
        g.key = key;
        Ok(changes)
    }
    pub fn step_game(&mut self, input: FrameInput) -> Result<()> {
        let mut g = self.game.take().context("2D app not started")?;
        let result = (|| {
            let binding = self
                .bindings
                .get_mut(self.doc.root_id())
                .expect("root binding");
            let state = binding
                .program
                .run_typed("game_step", &[g.state.clone(), input.value()])?;
            self.publish_game(&mut g, state).map(|_| ())
        })();
        self.game = Some(g);
        result
    }
    pub fn draw_game(&mut self, input: FrameInput) -> Result<Vm> {
        self.draw_at(input, None)
    }
    /// Present between fixed ticks. The optional checked export receives elapsed
    /// seconds since the latest authoritative tick, with no simulation mutation.
    pub fn draw_game_at(&mut self, input: FrameInput, remainder: f32) -> Result<Vm> {
        ensure!(
            remainder.is_finite() && (0.0..=1.0 / 60.0).contains(&remainder),
            "invalid presentation remainder"
        );
        self.draw_at(input, Some(remainder))
    }
    fn draw_at(&mut self, input: FrameInput, remainder: Option<f32>) -> Result<Vm> {
        let g = self.game.as_ref().context("2D app not started")?;
        let binding = self
            .bindings
            .get_mut(self.doc.root_id())
            .expect("root binding");
        let draws = if let Some(t) = remainder.filter(|_| g.smooth) {
            binding.program.run_typed(
                "game_draw_smooth",
                &[g.state.clone(), input.value(), Vm::F32(t.to_bits())],
            )?
        } else {
            binding
                .program
                .run_typed("game_draw", &[g.state.clone(), input.value()])?
        };
        ensure!(
            matches!(&draws,Vm::List(list) if list.len()<=8192),
            "frame exceeds 8192 drawing commands"
        );
        Ok(draws)
    }
    pub fn test_game(&mut self) -> Result<usize> {
        let b = self
            .bindings
            .get_mut(self.doc.root_id())
            .expect("root binding");
        let names = check_exports(&b.program)?;
        for name in &names {
            let result = b
                .program
                .run_typed(name, &[])
                .with_context(|| format!("running {name}"))?;
            ensure!(matches!(result, Vm::Bool(true)), "{name} returned false");
        }
        Ok(names.len())
    }
    pub(super) fn game_action(&mut self, context: Value) -> Result<Value> {
        let mut g = self.game.take().context("2D app not started")?;
        let result = (|| {
            let rev = self.doc.revision();
            let b = self
                .bindings
                .get_mut(self.doc.root_id())
                .expect("root binding");
            let state = b.program.run_action(g.state.clone(), context)?;
            let change = match self.publish_game(&mut g, state)? {
                Some(c) if c.revision != rev => c,
                _ => {
                    let c = self.doc.touch(rev)?;
                    self.notify();
                    c
                }
            };
            Ok(serde_json::to_value(change)?)
        })();
        self.game = Some(g);
        result
    }
}

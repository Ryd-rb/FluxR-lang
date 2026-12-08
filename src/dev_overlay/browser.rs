use super::*;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct DevelopmentOverlay {
    config: Config,
    history: History,
    paused: bool,
    anchor: Option<(f32, f32)>,
    area: Option<Region>,
}
#[wasm_bindgen]
impl DevelopmentOverlay {
    #[wasm_bindgen(constructor)]
    pub fn new(settings: &str) -> Result<DevelopmentOverlay, JsError> {
        let config = serde_json::from_str::<Config>(settings)?
            .validate()
            .map_err(|e| JsError::new(&e))?;
        Ok(Self {
            config,
            history: History::default(),
            paused: false,
            anchor: None,
            area: None,
        })
    }
    pub fn settings(&self) -> String {
        serde_json::to_string(&self.config).unwrap()
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn toggle(&mut self) -> bool {
        self.paused = !self.paused;
        self.anchor = None;
        self.area = None;
        self.paused
    }
    pub fn begin(&mut self, x: f32, y: f32) {
        if self.paused {
            self.anchor = Some((x, y));
            self.area = None;
        }
    }
    pub fn drag(&mut self, x: f32, y: f32) -> String {
        if let Some(a) = self.anchor {
            let mut r = Region::from_points(a, (x, y));
            r.width = r.width.max(1.);
            r.height = r.height.max(1.);
            self.area = Some(r);
        }
        serde_json::to_string(&self.area).unwrap()
    }
    pub fn end(&mut self) {
        self.anchor = None;
    }
    pub fn event(&mut self, id: &str, action: &str) {
        self.history.event(self.config.history_limit, id, action);
    }
    pub fn report(&self, note: &str, components: &str, target: &str) -> Result<String, JsError> {
        if !self.paused {
            return Err(JsError::new("Pause to report"));
        }
        let area = self.area.ok_or_else(|| JsError::new("Select an area"))?;
        let components: Vec<Component> = serde_json::from_str(components)?;
        let report = self
            .history
            .report(&self.config, area, note, &components, target)
            .map_err(|e| JsError::new(&e))?;
        Ok(serde_json::to_string(&report)?)
    }
}

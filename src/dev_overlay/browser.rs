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

    /// Strict v2 validation uses the same codec as the native transports.
    pub fn protocol_validate(&self, wire: &str) -> Result<String, JsError> {
        let message = protocol::Message::decode(wire.as_bytes()).map_err(|e| JsError::new(&e))?;
        let bytes = message.encode().map_err(|e| JsError::new(&e))?;
        Ok(String::from_utf8(bytes)?)
    }

    pub fn protocol_sha256(&self, text: &str) -> String {
        protocol::sha256(text.as_bytes())
    }

    /// The annotation is always built by the authoritative note/region model.
    /// Only bounded additive capture metadata comes from the host context.
    pub fn report_v2(
        &self,
        note: &str,
        components: &str,
        target: &str,
        context: &str,
    ) -> Result<String, JsError> {
        if context.len() > protocol::MAX_WIRE {
            return Err(JsError::new(
                "Development report context exceeds wire limit",
            ));
        }
        let mut message: protocol::Message = serde_json::from_str(context)?;
        let protocol::Message::Report(report) = &mut message else {
            return Err(JsError::new("Expected v2 report context"));
        };
        let capture = report.annotation.get("capture").cloned();
        report.annotation = serde_json::from_str(&self.report(note, components, target)?)?;
        if let Some(capture) = capture {
            report.annotation["capture"] = capture;
        }
        let bytes = message.encode().map_err(|e| JsError::new(&e))?;
        Ok(String::from_utf8(bytes)?)
    }

    /// Advisory client-side fence. The app adapter must repeat its own check at
    /// the actual publication boundary after any asynchronous preparation.
    pub fn protocol_check_base(
        &self,
        request: &str,
        report: &str,
        live: &str,
    ) -> Result<String, JsError> {
        if live.len() > protocol::MAX_WIRE {
            return Err(JsError::new("Development live capture exceeds wire limit"));
        }
        let request =
            protocol::Message::decode(request.as_bytes()).map_err(|e| JsError::new(&e))?;
        let report = protocol::Message::decode(report.as_bytes()).map_err(|e| JsError::new(&e))?;
        let (protocol::Message::Request(request), protocol::Message::Report(report)) =
            (request, report)
        else {
            return Err(JsError::new("Expected v2 request and retained report"));
        };
        let live: serde_json::Value = serde_json::from_str(live)?;
        let code: protocol::CodePin = serde_json::from_value(live["code"].clone())?;
        let mut observed = report.clone();
        observed.code = code.clone();
        observed.state_revision = serde_json::from_value(live["state_revision"].clone())?;
        protocol::Message::Report(observed.clone())
            .validate()
            .map_err(|e| JsError::new(&e))?;
        Ok(serde_json::to_string(
            &request
                .check_base(&report, &code, observed.state_revision.as_deref())
                .err(),
        )?)
    }
}

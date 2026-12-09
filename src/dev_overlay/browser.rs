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
    pub fn capture_history(&self) -> String {
        serde_json::json!({"event_range":self.history.range(),"events":self.history.events})
            .to_string()
    }
    pub fn reset_history(&mut self) {
        self.history.events.clear();
    }
    pub fn report(&self, note: &str, components: &str, target: &str) -> Result<String, JsError> {
        if !self.paused {
            return Err(JsError::new("Pause to report"));
        }
        let area = self.area.ok_or_else(|| JsError::new("Select an area"))?;
        if components.len() > protocol::MAX_WIRE {
            return Err(JsError::new("Component input exceeds limit"));
        }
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
        let mut capture = report.annotation.get("capture").cloned();
        report.annotation = serde_json::from_str(&self.report(note, components, target)?)?;
        #[derive(Deserialize)]
        struct Input {
            id: String,
            #[serde(default)]
            metadata: Option<inspection::Metadata>,
        }
        let rows: Vec<Input> = serde_json::from_str(components)?;
        let selected: std::collections::BTreeSet<_> = report.annotation["components"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["id"].as_str())
            .collect();
        let metadata = rows
            .into_iter()
            .filter(|row| selected.contains(row.id.as_str()))
            .filter_map(|row| row.metadata.map(|m| (row.id, m)))
            .collect();
        inspection::annotate(
            &mut report.annotation,
            &metadata,
            Some(&report.code),
            report.module.as_deref(),
        );
        if let Some(capture) = &mut capture {
            if capture["more_components"] == true {
                report.annotation["more_components"] = true.into();
            }
            if let Some(events) = capture.as_object_mut().and_then(|c| c.remove("events")) {
                let events: Vec<Event> = serde_json::from_value(events)?;
                let range = &capture["event_range"];
                let first = range["first"].as_u64().unwrap_or(u64::MAX);
                let last = range["last"]
                    .as_u64()
                    .ok_or_else(|| JsError::new("Invalid capture event range"))?;
                let ids: std::collections::BTreeSet<_> = report.annotation["components"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["id"].as_str())
                    .collect();
                let selected: Vec<_> = events
                    .into_iter()
                    .take(self.config.history_limit)
                    .filter(|e| {
                        (first..=last).contains(&e.sequence)
                            && ids.contains(e.id.as_str())
                            && e.id.len() <= 256
                            && e.action.chars().count() <= 256
                    })
                    .collect();
                report.annotation["events"] = serde_json::json!(selected);
                report.annotation["event_range"] = range.clone();
            }
            report.annotation["capture"] = capture.clone();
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

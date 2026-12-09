//! Development-only native controls. The message pump owns capture, so clicks
//! selected for a report cannot also activate application controls.
use super::*;
#[path = "../../../../src/dev_overlay/interaction.rs"]
pub(super) mod interaction;
use interaction::{Action, Mode};
#[path = "../../../../src/dev_overlay/windows_hotkey.rs"]
mod windows_hotkey;
use windows_hotkey::{Hotkey, hotkey};
#[path = "../../../../src/dev_overlay/note_budget.rs"]
mod note_budget;
#[path = "../source_buffer.rs"]
mod source_buffer;
use source_buffer::SourceBuffer;

pub(super) const CAPTURE_LOST: u32 = WM_APP + 137;
const HEIGHT: i32 = 580;
const WIDTH: i32 = 470;
const CAPTURE: usize = 1;
const PAUSE: usize = 2;
const SEND: usize = 3;
const PREVIEW: usize = 4;
const RELOAD: usize = 5;
const KEYBOARD: usize = 6;
const CLOSE: usize = 7;
const ADVANCED: usize = 8;
const LOAD: usize = 9;
const DISCARD_LOAD: usize = 10;
const COMPONENT_LIST: usize = 11;
const OPEN_LOCATION: usize = 12;

fn pause_key(data: &Value) -> Option<usize> {
    data["pause_key"]
        .as_str()?
        .strip_prefix('F')?
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=12).contains(n))
        .map(|n| VK_F1 as usize + n - 1)
}

/// Keep only the small startup handshake until the first pause-key press.
pub(super) fn retain_config(config: &mut Value, data: &Value) {
    for key in [
        "pause_key",
        "history_limit",
        "capture_generation",
        "outcome",
        "note_limit",
        "touch_keyboard",
        "source_path",
        "status",
        "resume",
    ] {
        if let Some(value) = data.get(key) {
            config[key] = value.clone();
        }
    }
}

pub(super) fn starts(msg: &MSG, config: &Value) -> bool {
    hotkey(
        msg.message,
        msg.wParam,
        msg.lParam,
        pause_key(config).unwrap_or(VK_F12 as usize),
    ) == Hotkey::Press
}

pub(super) struct Overlay {
    panel: HWND,
    outline: HWND,
    root: HWND,
    heading: HWND,
    capture: HWND,
    pause: HWND,
    detail: HWND,
    note: HWND,
    send_note: HWND,
    note_limit: usize,
    source: HWND,
    path: HWND,
    buffer: SourceBuffer,
    changing_source: bool,
    identity: HWND,
    load: HWND,
    discard_load: HWND,
    target: HWND,
    status: HWND,
    keyboard: HWND,
    keyboard_enabled: bool,
    preview: HWND,
    reload: HWND,
    advanced: bool,
    last_editor: HWND,
    font: HFONT,
    outgoing: Sender<Value>,
    mode: Mode,
    layout: Vec<(HWND, [i32; 4])>,
    visible: bool,
    paused: bool,
    capturing: bool,
    selecting: Option<POINT>,
    dragging: Option<POINT>,
    region: Value,
    components: Value,
    picker: HWND,
    open_location: HWND,
    catalog: Vec<Value>,
    catalog_generation: u64,
    selected_generation: Option<u64>,
    catalog_omitted: bool,
    selection_source: Option<String>,
    outcomes: std::collections::VecDeque<String>,
    capture_generation: u64,
    more_components: bool,
    events: std::collections::VecDeque<String>,
    history_limit: usize,
    pause_key: usize,
    scale: f64,
}

fn bounded_rows<'a>(rows: impl Iterator<Item = (&'a str, Value)>) -> (Vec<Value>, bool) {
    let mut selected = std::collections::BTreeMap::new();
    let mut more = false;
    for (id, row) in rows {
        selected.insert(id, row);
        if selected.len() > 512 {
            more = true;
            selected.pop_last();
        }
    }
    (selected.into_values().collect(), more)
}

unsafe fn control_rows(
    root: HWND,
    widgets: &HashMap<String, Widget>,
    area: (i32, i32, i32, i32),
) -> (Vec<Value>, bool) {
    let (x, y, w, h) = area;
    bounded_rows(widgets.iter().filter_map(|(id,widget)| {
        if IsWindowVisible(widget.hwnd)==0 {return None;}
        let mut r: RECT=std::mem::zeroed();
        if GetWindowRect(widget.hwnd,&mut r)==0 {return None;}
        let mut p=POINT {x:r.left,y:r.top};
        ScreenToClient(root,&mut p);
        let width=r.right-r.left;
        let height=r.bottom-r.top;
        (p.x < x+w && p.y < y+h && p.x+width > x && p.y+height > y).then(||
            (id.as_str(),json!({"id":id,"kind":format!("{:?}",widget.spec.kind),"bounds":{"x":p.x,"y":p.y,"width":width,"height":height}})))
    }))
}

#[cfg(test)]
#[test]
fn keyed_control_selection_is_bounded_after_hit_testing() {
    let keys: Vec<_> = (0..610).rev().map(|n| format!("id-{n:03}")).collect();
    let (rows, more) = bounded_rows(keys.iter().map(|id| (id.as_str(), json!({"id":id}))));
    assert!(more);
    assert_eq!(rows.len(), 512);
    assert_eq!(rows[0]["id"], "id-000");
    assert_eq!(rows.last().unwrap()["id"], "id-511");
}

impl Overlay {
    pub(super) fn new(root: HWND, outgoing: Sender<Value>, dpi: u32) -> Result<Box<Self>> {
        unsafe {
            let class_name = wide("FluxR.DevelopmentOverlay.v1");
            let class = WNDCLASSW {
                lpfnWndProc: Some(panel_proc),
                hInstance: GetModuleHandleW(null()),
                hCursor: LoadCursorW(0, IDC_ARROW),
                hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
                lpszClassName: class_name.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&class);
            let outline_name = wide("FluxR.DevelopmentSelection.v1");
            let outline_class = WNDCLASSW {
                lpfnWndProc: Some(outline_proc),
                lpszClassName: outline_name.as_ptr(),
                hInstance: class.hInstance,
                ..std::mem::zeroed()
            };
            RegisterClassW(&outline_class);
            let outline = CreateWindowExW(
                WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
                outline_name.as_ptr(),
                wide("").as_ptr(),
                WS_CHILD,
                0,
                0,
                1,
                1,
                root,
                0,
                class.hInstance,
                null(),
            );
            anyhow::ensure!(outline != 0, "Developer selection creation failed");
            let mut available: RECT = std::mem::zeroed();
            GetClientRect(root, &mut available);
            let scale = (dpi as f64 / 96.0)
                .min((available.right - 16).max(320) as f64 / WIDTH as f64)
                .min((available.bottom - 16).max(400) as f64 / HEIGHT as f64);
            let panel = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                class_name.as_ptr(),
                wide("FluxR developer overlay").as_ptr(),
                WS_CHILD | WS_BORDER | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                8,
                8,
                (WIDTH as f64 * scale) as i32,
                (HEIGHT as f64 * scale) as i32,
                root,
                0,
                class.hInstance,
                null(),
            );
            if panel == 0 {
                DestroyWindow(outline);
                anyhow::bail!("Developer overlay creation failed");
            }
            let font = Self::scaled_font(scale);
            let mut overlay = Box::new(Self {
                panel,
                outline,
                root,
                heading: 0,
                capture: 0,
                pause: 0,
                detail: 0,
                note: 0,
                send_note: 0,
                note_limit: 4096,
                source: 0,
                path: 0,
                buffer: SourceBuffer::default(),
                changing_source: false,
                identity: 0,
                load: 0,
                discard_load: 0,
                target: 0,
                status: 0,
                keyboard: 0,
                keyboard_enabled: true,
                preview: 0,
                reload: 0,
                advanced: false,
                last_editor: 0,
                font,
                outgoing,
                mode: Mode::Running,
                layout: Vec::new(),
                visible: false,
                paused: false,
                capturing: false,
                selecting: None,
                dragging: None,
                region: json!({"x":0,"y":0,"width":1,"height":1}),
                components: json!([]),
                picker: 0,
                open_location: 0,
                catalog: vec![],
                catalog_generation: 0,
                selected_generation: None,
                catalog_omitted: false,
                selection_source: None,
                outcomes: Default::default(),
                capture_generation: 1,
                more_components: false,
                events: Default::default(),
                history_limit: 12,
                pause_key: VK_F12 as usize,
                scale,
            });
            SetWindowLongPtrW(panel, GWLP_USERDATA, &mut *overlay as *mut Self as isize);
            overlay.heading = overlay.child(
                "STATIC",
                "FluxR development — drag here",
                STATIC_NOTIFY,
                0,
                10,
                8,
                385,
                28,
            );
            overlay.child("BUTTON", "×", 0, CLOSE, 420, 6, 34, 30);
            overlay.capture =
                overlay.child("BUTTON", "Capture region", 0, CAPTURE, 10, 42, 144, 36);
            overlay.pause = overlay.child("BUTTON", "Pause app", 0, PAUSE, 162, 42, 132, 36);
            overlay.keyboard = overlay.child("BUTTON", "Keyboard", 0, KEYBOARD, 302, 42, 152, 36);
            overlay.picker = overlay.child(
                "COMBOBOX",
                "Inspect components",
                (CBS_DROPDOWNLIST as u32) | WS_VSCROLL,
                COMPONENT_LIST,
                10,
                84,
                310,
                180,
            );
            overlay.open_location =
                overlay.child("BUTTON", "Open source", 0, OPEN_LOCATION, 325, 84, 129, 30);
            EnableWindow(overlay.open_location, 0);
            overlay.detail = overlay.child(
                "EDIT",
                "Ctrl+I opens components. Type an ID prefix, then use arrows and Enter. Ctrl+E reads events. Ctrl+H reads preview history.",
                ES_MULTILINE as u32 | ES_READONLY as u32 | WS_VSCROLL,
                0,
                10,
                118,
                444,
                62,
            );
            overlay.note = overlay.child(
                "EDIT",
                "",
                ES_MULTILINE as u32
                    | ES_AUTOVSCROLL as u32
                    | ES_WANTRETURN as u32
                    | WS_VSCROLL
                    | WS_BORDER,
                0,
                10,
                188,
                444,
                62,
            );
            SendMessageW(
                overlay.note,
                EM_SETCUEBANNER,
                0,
                wide("Describe the requested change").as_ptr() as isize,
            );
            overlay.target = overlay.child(
                "BUTTON",
                "Edit overlay itself",
                BS_AUTOCHECKBOX as u32,
                0,
                10,
                258,
                230,
                32,
            );
            overlay.child("BUTTON", "Code", 0, ADVANCED, 244, 254, 44, 36);
            overlay.send_note = overlay.child("BUTTON", "Send report", 0, SEND, 294, 254, 160, 36);
            SendMessageW(overlay.note, EM_SETLIMITTEXT, 1024 * 1024, 0);
            overlay.refresh_note_budget();
            overlay.last_editor = overlay.note;
            overlay.status = overlay.child(
                "STATIC",
                "Drag a region, describe the change, then Send.",
                0,
                0,
                10,
                534,
                444,
                38,
            );
            overlay.reflow(dpi);
            SetFocus(root);
            Ok(overlay)
        }
    }

    unsafe fn scaled_font(scale: f64) -> HFONT {
        CreateFontW(
            -(15.0 * scale) as i32,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            wide("Segoe UI").as_ptr(),
        )
    }
    unsafe fn create_code_controls(&mut self) {
        if self.path != 0 {
            return;
        }
        self.path = self.child(
            "EDIT",
            &self.buffer.selected.clone(),
            ES_AUTOHSCROLL as u32 | WS_BORDER,
            0,
            10,
            300,
            240,
            30,
        );
        self.load = self.child("BUTTON", "Load selected", 0, LOAD, 258, 300, 196, 30);
        self.identity = self.child("STATIC", "No module loaded", 0, 0, 10, 334, 444, 24);
        self.source = self.child(
            "EDIT",
            "",
            ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | ES_AUTOHSCROLL as u32
                | ES_WANTRETURN as u32
                | WS_VSCROLL
                | WS_HSCROLL
                | WS_BORDER,
            0,
            10,
            360,
            444,
            120,
        );
        SendMessageW(self.source, EM_SETLIMITTEXT, 1024 * 1024, 0);
        self.preview = self.child("BUTTON", "Preview FluxR", 0, PREVIEW, 10, 488, 136, 36);
        EnableWindow(self.preview, 0);
        self.reload = self.child("BUTTON", "Reload bundle", 0, RELOAD, 152, 488, 140, 36);
        self.discard_load = self.child(
            "BUTTON",
            "Discard + load",
            0,
            DISCARD_LOAD,
            298,
            488,
            156,
            36,
        );
        self.refresh_source_controls();
    }

    unsafe fn child(
        &mut self,
        class: &str,
        label: &str,
        style: u32,
        id: usize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> HWND {
        let s = |n: i32| (n as f64 * self.scale) as i32;
        let hwnd = CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(label).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | style,
            s(x),
            s(y),
            s(w),
            s(h),
            self.panel,
            id as isize,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(hwnd, WM_SETFONT, self.font as usize, 1);
        self.layout.push((hwnd, [x, y, w, h]));
        hwnd
    }

    unsafe fn refresh_catalog(&mut self, widgets: &HashMap<String, Widget>) {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(self.root, &mut r);
        (self.catalog, self.catalog_omitted) =
            control_rows(self.root, widgets, (0, 0, r.right, r.bottom));
        self.catalog_generation = self.capture_generation;
        SendMessageW(self.picker, CB_RESETCONTENT, 0, 0);
        SendMessageW(
            self.picker,
            CB_ADDSTRING,
            0,
            wide("Area only (viewport)").as_ptr() as isize,
        );
        for row in &self.catalog {
            let label = format!(
                "{}  {}",
                row["id"].as_str().unwrap_or(""),
                row["kind"].as_str().unwrap_or("")
            );
            SendMessageW(self.picker, CB_ADDSTRING, 0, wide(&label).as_ptr() as isize);
        }
        SendMessageW(self.picker, CB_SETCURSEL, 0, 0);
    }
    unsafe fn choose_component(&mut self, index: isize) {
        if self.catalog_generation != self.capture_generation {
            set_text(
                self.status,
                "Presentation changed. Ctrl+I refreshes components.",
            );
            return;
        }
        if index < 0 {
            return;
        }
        if index == 0 {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(self.root, &mut r);
            self.region = json!({"x":0,"y":0,"width":r.right,"height":r.bottom});
            self.components = json!([]);
        } else if let Some(row) = self.catalog.get(index as usize - 1) {
            self.region = row["bounds"].clone();
            self.components = json!([row]);
        } else {
            return;
        }
        SendMessageW(self.target, BM_SETCHECK, 0, 0);
        self.more_components = self.catalog_omitted;
        self.selection_source = None;
        EnableWindow(self.open_location, 0);
        self.mode = self.mode.next(Action::Choose);
        self.emit("capture");
        SetFocus(self.note);
    }
    pub(super) fn configure(&mut self, data: &Value) {
        if let Some(phases) = data["phases"].as_array() {
            for phase in phases.iter().filter_map(Value::as_str).take(32) {
                if self.outcomes.len() == 32 {
                    self.outcomes.pop_front();
                }
                self.outcomes.push_back(phase.chars().take(1024).collect());
            }
        }
        if let Some(events) = data["inspection_events"].as_str() {
            set_text(self.detail, events);
        }
        if let Some(details) = data.get("selection_detail") {
            self.selected_generation = data["capture_generation"].as_u64();
            self.selection_source = details["source"]["module"].as_str().map(str::to_owned);
            unsafe {
                EnableWindow(
                    self.open_location,
                    i32::from(self.selection_source.is_some()),
                );
            }
            if let Some(label) = details["description"].as_str() {
                set_text(self.detail, label);
            }
        }
        if let Some(g) = data["present_generation"].as_u64() {
            if self.outcomes.len() == 32 {
                self.outcomes.pop_front();
            }
            self.outcomes
                .push_back(format!("Applying controls for generation {g}"));
        }
        if let Some(outcome) = data["outcome"]
            .as_str()
            .filter(|s| self.outcomes.back().is_none_or(|last| last != *s))
        {
            if self.outcomes.len() == 32 {
                self.outcomes.pop_front();
            }
            self.outcomes
                .push_back(outcome.chars().take(1024).collect());
        }
        if let Some(g) = data["capture_generation"].as_u64() {
            if self.capture_generation != g
                && let Some(old) = self.selected_generation
            {
                set_text(
                    self.detail,
                    &format!(
                        "Selection retained from generation {old}; running generation {g}. Ctrl+I refreshes components."
                    ),
                );
            }
            self.capture_generation = g;
        }
        if data["send_failed"] == true {
            self.mode = self.mode.next(Action::Failed);
        }
        if data["resume"] == true {
            self.mode = self.mode.next(Action::Sent).next(Action::Close);
            self.paused = false;
            self.visible = false;
            unsafe {
                self.cancel_capture();
                ShowWindow(self.panel, SW_HIDE);
                ShowWindow(self.outline, SW_HIDE);
                SetFocus(self.root);
            }
            set_text(self.pause, "Pause app");
        }
        if let Some(enabled) = data["touch_keyboard"].as_bool() {
            self.keyboard_enabled = enabled;
            unsafe {
                EnableWindow(self.keyboard, i32::from(enabled));
            }
        }
        if let Some(key) = pause_key(data) {
            self.pause_key = key;
        }
        if let Some(limit) = data["history_limit"].as_u64() {
            self.history_limit = limit.min(512) as usize;
        }
        if let Some(limit) = data["note_limit"].as_u64() {
            self.note_limit = limit.min(16384) as usize;
            unsafe {
                self.refresh_note_budget();
            }
        }
        if self.path == 0
            && let Some(path) = data["source_path"].as_str()
        {
            self.buffer.select(path.to_owned());
        }
        if let Some(reply) = data.get("source_load") {
            let source = reply["revision"].as_str().zip(reply["source"].as_str());
            if !self.buffer.complete(
                reply["request"].as_u64().unwrap_or(0),
                reply["path"].as_str().unwrap_or(""),
                source,
            ) {
                return; // A reply for an abandoned selection cannot replace its draft/status.
            }
            if let Some(buffer) = &self.buffer.loaded {
                self.changing_source = true;
                set_text(self.source, &buffer.text.replace('\n', "\r\n"));
                self.changing_source = false;
                if source.is_some()
                    && let Some((a, b)) = reply["selection"]
                        .as_array()
                        .and_then(|v| Some((v.first()?.as_u64()?, v.get(1)?.as_u64()?)))
                {
                    unsafe {
                        SendMessageW(self.source, EM_SETSEL, a as usize, b as isize);
                        SetFocus(self.source);
                    }
                }
            }
        }
        if let Some(reply) = data.get("source_accepted") {
            if let (Some(path), Some(previous), Some(revision), Some(source)) = (
                reply["path"].as_str(),
                reply["previous_revision"].as_str(),
                reply["revision"].as_str(),
                reply["source"].as_str(),
            ) {
                self.buffer.accepted(path, previous, revision, source);
            }
        }
        unsafe {
            self.refresh_source_controls();
        }
        if let Some(status) = data["status"].as_str() {
            set_text(self.status, status);
        }
    }

    unsafe fn refresh_source_controls(&self) {
        if self.path == 0 {
            return;
        }
        EnableWindow(self.preview, i32::from(self.buffer.preview().is_some()));
        EnableWindow(
            self.source,
            i32::from(self.buffer.loaded.is_some() && self.buffer.pending.is_none()),
        );
        let label = match &self.buffer.loaded {
            Some(buffer) => format!(
                "Loaded: {} · {}{}",
                buffer.path,
                &buffer.revision[..buffer.revision.len().min(12)],
                if buffer.dirty { " · draft" } else { "" }
            ),
            None => "No module loaded".into(),
        };
        set_text(self.identity, &label);
    }

    fn sync_source_controls(&mut self) {
        if self.path != 0 {
            self.buffer.select(text(self.path));
            if !self.changing_source {
                self.buffer.edit(text(self.source).replace("\r\n", "\n"));
            }
            unsafe {
                self.refresh_source_controls();
            }
        }
    }

    fn request_source(&mut self, action: &str, discard: bool) {
        self.sync_source_controls();
        match self.buffer.request(discard) {
            Ok(_) => {
                self.emit(action);
                set_text(
                    self.status,
                    "Loading selected module; draft retained until success",
                );
            }
            Err(error) => set_text(self.status, error),
        }
        unsafe {
            self.refresh_source_controls();
        }
    }

    unsafe fn refresh_note_budget(&self) -> bool {
        let budget = note_budget::NoteBudget::new(&text(self.note), self.note_limit);
        set_text(
            self.send_note,
            &format!("Send · {}/{} B", budget.used, budget.limit),
        );
        EnableWindow(self.send_note, i32::from(budget.valid()));
        budget.valid()
    }

    pub(super) fn record(&mut self, event: &Value) {
        self.events.push_back(format!(
            "{} {}",
            event["id"].as_str().unwrap_or("app"),
            event["type"].as_str().unwrap_or("event")
        ));
        while self.events.len() > self.history_limit {
            self.events.pop_front();
        }
    }

    pub(super) fn paused(&self) -> bool {
        self.paused
    }
    pub(super) fn owns(&self, hwnd: HWND) -> bool {
        unsafe { hwnd == self.panel || IsChild(self.panel, hwnd) != 0 }
    }
    pub(super) fn panel(&self) -> HWND {
        self.panel
    }

    fn emit(&self, action: &str) {
        let preview = self.buffer.preview();
        if action == "preview" && preview.is_none() {
            return;
        }
        let mut viewport: RECT = unsafe { std::mem::zeroed() };
        unsafe {
            GetClientRect(self.root, &mut viewport);
        }
        let _ = self.outgoing.send(json!({"capture_generation":self.capture_generation,
            "viewport":{"width":viewport.right,"height":viewport.bottom,"dpi":unsafe { GetDpiForWindow(self.root).max(96) } as f64 / 96.0},"more_components":self.more_components,"type":"dev_overlay","action":action,"paused":self.paused,
            "region":self.region,"components":self.components,"note":note_budget::submitted(&text(self.note)),
            "source":if action=="preview" {preview.map(|b| b.text.clone())} else {None},
            "buffer_revision":preview.map(|b| b.revision.clone()),
            "load_request":self.buffer.pending.as_ref().map(|request| request.id),
            "source_path":if action=="preview" {preview.map(|b| b.path.clone()).unwrap_or_default()} else {self.buffer.selected.clone()},
            "target":if unsafe { SendMessageW(self.target,BM_GETCHECK,0,0) } == BST_CHECKED as isize { "overlay" } else { "app" }}));
    }

    pub(super) fn pump(&mut self, msg: &MSG, widgets: &HashMap<String, Widget>) -> bool {
        unsafe {
            if self.visible
                && msg.message == WM_KEYDOWN
                && GetKeyState(VK_CONTROL as i32) < 0
                && GetKeyState(VK_MENU as i32) >= 0
            {
                if msg.wParam == VK_RETURN as usize
                    && GetFocus() == self.note
                    && !composing_at(self.note)
                {
                    if (msg.lParam as usize & (1 << 30)) == 0 {
                        PostMessageW(self.panel, WM_COMMAND, SEND, self.send_note);
                    }
                    return true;
                }
                if msg.wParam == usize::from(b'I') {
                    self.cancel_capture();
                    self.refresh_catalog(widgets);
                    SetFocus(self.picker);
                    SendMessageW(self.picker, CB_SHOWDROPDOWN, 1, 0);
                    return true;
                }
                if msg.wParam == usize::from(b'E') {
                    self.cancel_capture();
                    self.emit("events");
                    SetFocus(self.detail);
                    return true;
                }
                if msg.wParam == usize::from(b'H') {
                    self.cancel_capture();
                    let history = self
                        .outcomes
                        .iter()
                        .rev()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\r\n");
                    set_text(
                        self.detail,
                        if history.is_empty() {
                            "No preview history"
                        } else {
                            &history
                        },
                    );
                    SetFocus(self.detail);
                    return true;
                }
            }
            let action = hotkey(msg.message, msg.wParam, msg.lParam, self.pause_key);
            if action != Hotkey::Pass {
                if action == Hotkey::Press {
                    self.visible = !self.visible;
                    if self.visible {
                        self.paused = true;
                        set_text(self.pause, "Resume app");
                    }
                    if !self.visible {
                        self.mode = self.mode.next(Action::Close);
                        self.cancel_capture();
                        self.paused = false;
                        self.emit("pause");
                        set_text(self.pause, "Pause app");
                    }
                    ShowWindow(self.panel, SW_HIDE);
                    ShowWindow(self.outline, SW_HIDE);
                    SetWindowPos(
                        self.panel,
                        HWND_TOP,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    if self.visible {
                        self.refresh_catalog(widgets);
                        self.arm_capture();
                        self.emit("open");
                        SetFocus(self.root);
                    } else {
                        SetFocus(self.root);
                    }
                }
                return true;
            }
            if matches!(msg.message, WM_SYSKEYDOWN | WM_SYSKEYUP) {
                return false;
            }
            if msg.hwnd == self.panel || IsChild(self.panel, msg.hwnd) != 0 {
                if matches!(msg.hwnd, h if h==self.note || h==self.source || h==self.path) {
                    self.last_editor = msg.hwnd;
                }
                if msg.message == WM_LBUTTONDOWN && msg.hwnd == self.heading {
                    self.dragging = Some(msg.pt);
                    SetCapture(self.panel);
                    return true;
                }
                if msg.message == WM_MOUSEMOVE && self.dragging.is_some() {
                    let previous = self.dragging.replace(msg.pt).unwrap();
                    let mut r: RECT = std::mem::zeroed();
                    GetWindowRect(self.panel, &mut r);
                    let mut point = POINT {
                        x: r.left + msg.pt.x - previous.x,
                        y: r.top + msg.pt.y - previous.y,
                    };
                    ScreenToClient(self.root, &mut point);
                    SetWindowPos(
                        self.panel,
                        HWND_TOP,
                        point.x.max(0),
                        point.y.max(0),
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    return true;
                }
                if msg.message == WM_LBUTTONUP && self.dragging.take().is_some() {
                    ReleaseCapture();
                    return true;
                }
                return false;
            }
            if self.capturing {
                let mut point = msg.pt;
                if matches!(
                    msg.message,
                    WM_POINTERDOWN | WM_POINTERUP | WM_POINTERUPDATE
                ) {
                    use windows_sys::Win32::UI::Input::Pointer::{
                        GetPointerInfo, POINTER_FLAG_PRIMARY, POINTER_INFO,
                    };
                    let mut info: POINTER_INFO = std::mem::zeroed();
                    if GetPointerInfo((msg.wParam & 0xffff) as u32, &mut info) == 0
                        || info.pointerFlags & POINTER_FLAG_PRIMARY == 0
                    {
                        return true;
                    }
                    point = info.ptPixelLocation;
                }
                let message = match msg.message {
                    WM_POINTERDOWN => WM_LBUTTONDOWN,
                    WM_POINTERUP => WM_LBUTTONUP,
                    WM_POINTERUPDATE => WM_MOUSEMOVE,
                    other => other,
                };
                match message {
                    WM_KEYDOWN if msg.wParam == VK_ESCAPE as usize => {
                        self.cancel_capture();
                        return true;
                    }
                    WM_LBUTTONDOWN => {
                        self.selecting = Some(point);
                        SetCapture(self.root);
                        self.draw_selection(point);
                        return true;
                    }
                    WM_MOUSEMOVE if self.selecting.is_some() => {
                        self.draw_selection(point);
                        return true;
                    }
                    WM_LBUTTONUP => {
                        if let Some(start) = self.selecting.take() {
                            let mut a = start;
                            let mut b = point;
                            ScreenToClient(self.root, &mut a);
                            ScreenToClient(self.root, &mut b);
                            let x = a.x.min(b.x);
                            let y = a.y.min(b.y);
                            let w = (b.x - a.x).abs().max(1);
                            let h = (b.y - a.y).abs().max(1);
                            self.region = json!({"x":x,"y":y,"width":w,"height":h});
                            let (components, more) = control_rows(self.root, widgets, (x, y, w, h));
                            self.more_components = more;
                            self.components = json!(components);
                            let labels: Vec<_> = components
                                .iter()
                                .map(|c| {
                                    format!("{} {}", c["id"].as_str().unwrap_or(""), c["bounds"])
                                })
                                .collect();
                            set_text(
                                self.detail,
                                &format!(
                                    "Region {x},{y} {w}×{h}\r\n{}\r\nRecent: {}",
                                    labels.join("\r\n"),
                                    self.events.iter().cloned().collect::<Vec<_>>().join(", ")
                                ),
                            );
                            self.cancel_capture();
                            self.mode = self.mode.next(Action::Choose);
                            self.emit("capture");
                            SetFocus(self.note);
                            self.last_editor = self.note;
                            if self.keyboard_enabled
                                && let Err(error) = crate::show_touch_keyboard(self.root)
                            {
                                set_text(self.status, &error);
                            }
                        }
                        return true;
                    }
                    _ => {}
                }
            }
            self.paused
                && (matches!(
                    msg.message,
                    WM_KEYDOWN
                        | WM_KEYUP
                        | WM_CHAR
                        | WM_SYSKEYDOWN
                        | WM_SYSKEYUP
                        | WM_MOUSEWHEEL
                        | WM_LBUTTONDOWN
                        | WM_LBUTTONUP
                        | WM_RBUTTONDOWN
                        | WM_RBUTTONUP
                        | WM_MOUSEMOVE
                        | WM_TIMER
                        | WM_POINTERDOWN
                        | WM_POINTERUP
                        | WM_POINTERUPDATE
                ) || msg.message == touch::MESSAGE)
        }
    }

    unsafe fn cancel_capture(&mut self) {
        if GetWindowLongPtrW(self.outline, GWLP_USERDATA) != 0 {
            ShowWindow(self.outline, SW_HIDE);
        }
        self.selecting = None;
        self.capturing = false;
        if GetCapture() == self.root || GetCapture() == self.panel {
            ReleaseCapture();
        }
        set_text(self.capture, "Capture region");
        if self.visible {
            ShowWindow(self.panel, SW_SHOW);
            SetWindowPos(
                self.panel,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    unsafe fn arm_capture(&mut self) {
        self.mode = self.mode.next(Action::Open).next(Action::Start);
        self.capturing = true;
        self.selecting = None;
        ShowWindow(self.panel, SW_HIDE);
        SetWindowLongPtrW(self.outline, GWLP_USERDATA, 1);
        SetWindowPos(
            self.outline,
            HWND_TOP,
            8,
            8,
            (240.0 * self.scale) as i32,
            (34.0 * self.scale) as i32,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        InvalidateRect(self.outline, null(), 1);
    }

    unsafe fn draw_selection(&self, end: POINT) {
        if let Some(mut start) = self.selecting {
            SetWindowLongPtrW(self.outline, GWLP_USERDATA, 0);
            let mut end = end;
            ScreenToClient(self.root, &mut start);
            ScreenToClient(self.root, &mut end);
            SetWindowPos(
                self.outline,
                HWND_TOP,
                start.x.min(end.x),
                start.y.min(end.y),
                (end.x - start.x).abs().max(2),
                (end.y - start.y).abs().max(2),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            InvalidateRect(self.outline, null(), 1);
        }
    }
    pub(super) unsafe fn reflow(&mut self, dpi: u32) {
        let mut available: RECT = std::mem::zeroed();
        GetClientRect(self.root, &mut available);
        let height = if self.advanced { HEIGHT } else { 350 };
        let previous = self.scale;
        self.scale = (dpi as f64 / 96.)
            .min((available.right - 4).max(1) as f64 / WIDTH as f64)
            .min((available.bottom - 4).max(1) as f64 / height as f64);
        if (previous * 15.).round() != (self.scale * 15.).round() {
            let font = Self::scaled_font(self.scale);
            if font != 0 {
                for &(hwnd, _) in &self.layout {
                    SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
                }
                DeleteObject(self.font);
                self.font = font;
            }
        }
        let s = |n: i32| (n as f64 * self.scale) as i32;
        for &(hwnd, [x, y, w, h]) in &self.layout {
            SetWindowPos(
                hwnd,
                0,
                s(x),
                s(y),
                s(w).max(1),
                s(h).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        let mut pos: RECT = std::mem::zeroed();
        GetWindowRect(self.panel, &mut pos);
        let mut point = POINT {
            x: pos.left,
            y: pos.top,
        };
        ScreenToClient(self.root, &mut point);
        SetWindowPos(
            self.panel,
            0,
            point.x.clamp(0, (available.right - s(WIDTH)).max(0)),
            point.y.clamp(0, (available.bottom - s(height)).max(0)),
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        self.arrange();
    }
    pub(super) unsafe fn check_capture(&mut self) {
        if (self.selecting.is_some() || self.dragging.is_some())
            && GetCapture() != self.root
            && GetCapture() != self.panel
        {
            self.lost_capture();
        }
    }
    pub(super) unsafe fn lost_capture(&mut self) {
        if self.capturing || self.dragging.is_some() {
            self.mode = self.mode.next(Action::Lost);
            self.dragging = None;
            self.cancel_capture();
        }
    }
    unsafe fn arrange(&self) {
        let s = |n: i32| (n as f64 * self.scale) as i32;
        for hwnd in [
            self.path,
            self.source,
            self.preview,
            self.reload,
            self.load,
            self.discard_load,
            self.identity,
        ] {
            ShowWindow(hwnd, if self.advanced { SW_SHOW } else { SW_HIDE });
        }
        SetWindowPos(
            self.status,
            0,
            s(10),
            s(if self.advanced { 534 } else { 300 }),
            s(444),
            s(38),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        SetWindowPos(
            self.panel,
            HWND_TOP,
            0,
            0,
            s(WIDTH),
            s(if self.advanced { HEIGHT } else { 350 }),
            SWP_NOMOVE | SWP_NOACTIVATE,
        );
    }

    unsafe fn select_overlay(&mut self) {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(self.panel, &mut r);
        let mut p = POINT {
            x: r.left,
            y: r.top,
        };
        ScreenToClient(self.root, &mut p);
        self.region = json!({"x":p.x,"y":p.y,"width":r.right-r.left,"height":r.bottom-r.top});
        let controls = [
            ("overlay.capture", "button", self.capture),
            ("overlay.pause", "button", self.pause),
            ("overlay.selection", "detail", self.detail),
            ("overlay.note", "multiline", self.note),
            ("overlay.source", "multiline", self.source),
            ("overlay.module", "input", self.path),
            ("overlay.target", "checkbox", self.target),
            ("overlay.keyboard", "button", self.keyboard),
            ("overlay.status", "label", self.status),
        ];
        let mut components = Vec::new();
        for (id, kind, hwnd) in controls {
            if hwnd == 0 {
                continue;
            }
            GetWindowRect(hwnd, &mut r);
            p = POINT {
                x: r.left,
                y: r.top,
            };
            ScreenToClient(self.root, &mut p);
            components.push(json!({"id":id,"kind":kind,"bounds":{"x":p.x,"y":p.y,"width":r.right-r.left,"height":r.bottom-r.top}}));
        }
        self.components = json!(components);
        self.more_components = false;
        set_text(
            self.detail,
            "Selected native overlay controls. Rust changes require rebuilding; configuration uses FLUXR_OVERLAY_CONFIG.",
        );
    }
}

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Overlay;
    if ptr.is_null() || msg != WM_COMMAND {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let o = &mut *ptr;
    if ((wp >> 16) & 0xffff) == EN_CHANGE as usize && lp == o.note && o.send_note != 0 {
        o.refresh_note_budget();
        return 0;
    }
    if ((wp >> 16) & 0xffff) == EN_CHANGE as usize && (lp == o.path || lp == o.source) {
        if !o.changing_source {
            o.sync_source_controls();
        }
        return 0;
    }
    if (wp & 0xffff) == COMPONENT_LIST && ((wp >> 16) & 0xffff) == CBN_SELENDOK as usize {
        o.choose_component(SendMessageW(o.picker, CB_GETCURSEL, 0, 0));
        return 0;
    }
    if ((wp >> 16) & 0xffff) != BN_CLICKED as usize {
        return 0;
    }
    match wp & 0xffff {
        CAPTURE => {
            o.arm_capture();
            o.paused = true;
            set_text(o.pause, "Resume app");
            o.emit("pause");
            set_text(o.capture, "Drag app region…");
            ShowWindow(o.outline, SW_HIDE);
            ShowWindow(o.panel, SW_HIDE);
        }
        OPEN_LOCATION => {
            if let Some(module) = o.selection_source.clone() {
                o.advanced = true;
                o.create_code_controls();
                o.reflow(windows_sys::Win32::UI::HiDpi::GetDpiForWindow(o.root).max(96));
                set_text(o.path, &module);
                o.request_source("selected_source", false);
            }
        }
        ADVANCED => {
            o.advanced = !o.advanced;
            if o.advanced {
                o.create_code_controls();
                if o.buffer.loaded.is_none() && o.buffer.pending.is_none() {
                    o.request_source("code", false);
                }
            }
            o.reflow(windows_sys::Win32::UI::HiDpi::GetDpiForWindow(o.root).max(96));
        }
        PAUSE => {
            o.paused = !o.paused;
            set_text(o.pause, if o.paused { "Resume app" } else { "Pause app" });
            o.emit("pause");
        }
        SEND => {
            if !o.refresh_note_budget() {
                let budget = note_budget::NoteBudget::new(&text(o.note), o.note_limit);
                set_text(
                    o.status,
                    &format!("Edit the note before sending · {}", budget.count()),
                );
                return 0;
            }
            if SendMessageW(o.target, BM_GETCHECK, 0, 0) == BST_CHECKED as isize {
                o.select_overlay();
                o.emit("capture");
            }
            if matches!(o.mode, Mode::Sending) {
                return 0;
            }
            o.mode = o
                .mode
                .next(Action::Open)
                .next(Action::Choose)
                .next(Action::Send);
            o.emit("send");
        }
        PREVIEW => {
            o.sync_source_controls();
            o.emit("preview");
        }
        LOAD => o.request_source("code", false),
        DISCARD_LOAD => o.request_source("code", true),
        RELOAD => o.request_source("reload", false),
        KEYBOARD => {
            if o.keyboard_enabled {
                SetFocus(o.last_editor);
                if let Err(error) = crate::show_touch_keyboard(o.root) {
                    set_text(o.status, &error);
                }
            }
        }
        CLOSE => {
            o.mode = o.mode.next(Action::Close);
            o.visible = false;
            o.paused = false;
            o.cancel_capture();
            ShowWindow(o.panel, SW_HIDE);
            ShowWindow(o.outline, SW_HIDE);
            o.emit("pause");
            SetFocus(o.root);
        }
        _ => {}
    }
    0
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.panel, GWLP_USERDATA, 0);
            DestroyWindow(self.panel);
            DestroyWindow(self.outline);
            DeleteObject(self.font);
        }
    }
}

#[cfg(test)]
mod source_control_tests {
    use super::*;

    #[test]
    fn private_desktop_keyboard_selection_sends_the_focused_native_draft() {
        unsafe extern "system" {
            fn CreateDesktopW(
                name: *const u16,
                device: *const u16,
                mode: *const std::ffi::c_void,
                flags: u32,
                access: u32,
                security: *const std::ffi::c_void,
            ) -> isize;
            fn SetThreadDesktop(desktop: isize) -> i32;
            fn CloseDesktop(desktop: isize) -> i32;
        }
        let name = wide(&format!("FluxR.Overlay.Keyboard.{}", std::process::id()));
        let desktop = unsafe { CreateDesktopW(name.as_ptr(), null(), null(), 0, 0x83, null()) };
        assert_ne!(desktop, 0);
        let result = std::thread::spawn(move || unsafe {
            assert_ne!(SetThreadDesktop(desktop), 0);
            let (outgoing, incoming) = std::sync::mpsc::channel();
            let mut state = window(
                "Private keyboard contract",
                outgoing.clone(),
                Arc::new(Mutex::new(Pending::default())),
            )
            .unwrap();
            state
                .apply(
                    parse(json!({"controls":[{"id":"topic","kind":"button","label":"Topic"}]}))
                        .unwrap(),
                )
                .unwrap();
            ShowWindow(state.hwnd, SW_SHOWNOACTIVATE);
            let mut overlay = Overlay::new(state.hwnd, outgoing, 96).unwrap();
            overlay.configure(&json!({"touch_keyboard":false}));
            let mut msg: MSG = std::mem::zeroed();
            msg.hwnd = state.hwnd;
            msg.message = WM_KEYDOWN;
            msg.wParam = VK_F12 as usize;
            assert!(overlay.pump(&msg, &state.widgets) && overlay.paused());
            let mut keys = [0u8; 256];
            keys[VK_CONTROL as usize] = 0x80;
            assert_ne!(SetKeyboardState(keys.as_ptr()), 0);
            msg.wParam = usize::from(b'I');
            assert!(overlay.pump(&msg, &state.widgets));
            assert_eq!(GetFocus(), overlay.picker);
            keys[VK_CONTROL as usize] = 0;
            assert_ne!(SetKeyboardState(keys.as_ptr()), 0);
            SendMessageW(overlay.picker, WM_KEYDOWN, VK_END as usize, 0);
            SendMessageW(overlay.picker, WM_KEYDOWN, VK_RETURN as usize, 0);
            assert_eq!(GetFocus(), overlay.note);
            for unit in "native 入力".encode_utf16() {
                SendMessageW(overlay.note, WM_CHAR, unit as usize, 0);
            }
            assert_eq!(text(overlay.note), "native 入力");
            keys[VK_CONTROL as usize] = 0x80;
            assert_ne!(SetKeyboardState(keys.as_ptr()), 0);
            msg.hwnd = overlay.note;
            msg.wParam = VK_RETURN as usize;
            assert!(overlay.pump(&msg, &state.widgets));
            let mut command: MSG = std::mem::zeroed();
            assert_ne!(
                PeekMessageW(
                    &mut command,
                    overlay.panel,
                    WM_COMMAND,
                    WM_COMMAND,
                    PM_REMOVE
                ),
                0
            );
            DispatchMessageW(&command);
            let sent = incoming
                .try_iter()
                .find(|row| row["action"] == "send")
                .unwrap();
            assert_eq!(sent["note"], "native 入力");
            assert_eq!(sent["components"][0]["id"], "topic");
            drop(overlay);
            destroy(state);
        })
        .join();
        unsafe {
            CloseDesktop(desktop);
        }
        result.unwrap();
    }

    #[test]
    fn programmatic_overlay_resume_clears_pending_scroll_input() {
        let (outgoing, _events) = std::sync::mpsc::channel();
        let mut state = window(
            "Programmatic resume",
            outgoing.clone(),
            std::sync::Arc::new(std::sync::Mutex::new(Pending::default())),
        )
        .unwrap();
        state.apply(parse(json!({"controls":[]})).unwrap()).unwrap();
        let mut overlay = Overlay::new(state.hwnd, outgoing, 96).unwrap();
        overlay.paused = true;
        state.overlay = Some(overlay);
        state.sync_overlay_pause();
        state.wheel_remainder = 60;
        state.motion.request(0, 100, 10, true);
        state
            .apply(parse(json!({"controls":[],"dev_overlay":{"resume":true}})).unwrap())
            .unwrap();
        let stopped = !state.motion.active() && state.wheel_remainder == 0;
        unsafe {
            let hwnd = state.hwnd;
            MoveWindow(hwnd, 0, 0, 340, 235, 0);
            let overlay = state.overlay.as_mut().unwrap();
            set_text(overlay.note, "retained draft");
            overlay.reflow(144);
            for control in [overlay.pause, overlay.send_note, overlay.note] {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(control, &mut r);
                let mut bottom = POINT {
                    x: r.right,
                    y: r.bottom,
                };
                ScreenToClient(hwnd, &mut bottom);
                let mut client: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut client);
                assert!(
                    bottom.x <= client.right
                        && bottom.y <= client.bottom
                        && r.right > r.left
                        && r.bottom > r.top
                );
            }
            assert_eq!(text(overlay.note), "retained draft");
        }
        destroy(state);
        assert!(stopped, "resume left pending scroll input");
    }
    #[test]
    fn inspector_control_chooses_exact_overlap_and_rejects_stale_catalog() {
        unsafe {
            struct Root(HWND);
            impl Drop for Root {
                fn drop(&mut self) {
                    unsafe {
                        DestroyWindow(self.0);
                    }
                }
            }
            let root = Root(CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                900,
                900,
                0,
                0,
                GetModuleHandleW(null()),
                null(),
            ));
            assert_ne!(root.0, 0);
            let (outgoing, incoming) = std::sync::mpsc::channel();
            let mut overlay = Overlay::new(root.0, outgoing, 96).unwrap();
            let bounds = json!({"x":1,"y":1,"width":20,"height":10});
            overlay.catalog = ["back", "front"]
                .map(|id| json!({"id":id,"kind":"input","bounds":bounds}))
                .to_vec();
            overlay.catalog_generation = overlay.capture_generation;
            overlay.choose_component(2);
            let captured = incoming.try_recv().unwrap();
            assert_eq!(captured["action"], "capture");
            assert_eq!(captured["components"].as_array().unwrap().len(), 1);
            assert_eq!(captured["components"][0]["id"], "front");
            overlay.capture_generation += 1;
            overlay.choose_component(1);
            assert!(incoming.try_recv().is_err());
        }
    }
    #[test]
    fn hidden_source_controls_disable_mismatched_preview_and_retain_failed_switch_drafts() {
        unsafe {
            struct Root(HWND);
            impl Drop for Root {
                fn drop(&mut self) {
                    unsafe {
                        DestroyWindow(self.0);
                    }
                }
            }
            let root = Root(CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                900,
                900,
                0,
                0,
                GetModuleHandleW(null()),
                null(),
            ));
            assert_ne!(root.0, 0);
            let (outgoing, incoming) = std::sync::mpsc::channel();
            let mut overlay = Overlay::new(root.0, outgoing, 96).unwrap();
            overlay.configure(&json!({"source_path":"a.fluxr"}));
            overlay.create_code_controls();
            overlay.request_source("code", false);
            let a = incoming.try_recv().unwrap();
            assert_eq!(a["source_path"], "a.fluxr");
            assert_eq!(IsWindowEnabled(overlay.preview), 0);
            overlay.configure(&json!({"source_load":{"request":a["load_request"],
                "path":"a.fluxr","revision":"revision-a","source":"source A"}}));
            assert_ne!(IsWindowEnabled(overlay.preview), 0);
            set_text(overlay.path, "b.fluxr");
            overlay.sync_source_controls();
            assert_eq!(IsWindowEnabled(overlay.preview), 0);
            overlay.emit("preview");
            assert!(incoming.try_recv().is_err());
            overlay.request_source("code", false);
            let b = incoming.try_recv().unwrap();
            overlay.configure(&json!({"source_load":{"request":b["load_request"],
                "path":"b.fluxr","revision":"revision-b","source":"different source B"}}));
            assert!(text(overlay.identity).contains("b.fluxr"));
            overlay.emit("preview");
            let preview = incoming.try_recv().unwrap();
            assert_eq!(preview["source_path"], "b.fluxr");
            assert_eq!(preview["source"], "different source B");
            assert_eq!(preview["buffer_revision"], "revision-b");
            set_text(overlay.source, "draft B");
            set_text(overlay.path, "unknown.fluxr");
            overlay.sync_source_controls();
            overlay.request_source("code", false);
            assert!(incoming.try_recv().is_err());
            overlay.request_source("code", true);
            let unknown = incoming.try_recv().unwrap();
            overlay.configure(&json!({"status":"Rejected: Unknown bundle module",
                "source_load":{"request":unknown["load_request"],"path":"unknown.fluxr"}}));
            assert_eq!(text(overlay.source), "draft B");
            assert_eq!(IsWindowEnabled(overlay.preview), 0);
            set_text(overlay.path, "b.fluxr");
            overlay.sync_source_controls();
            assert_ne!(IsWindowEnabled(overlay.preview), 0);
            assert_eq!(text(overlay.source), "draft B");
        }
    }
}

unsafe extern "system" fn outline_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    if msg == WM_NCHITTEST {
        return HTTRANSPARENT as isize;
    }
    if msg == WM_PAINT {
        let mut paint: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut paint);
        let mut rect: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rect);
        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0 {
            FillRect(dc, &rect, (COLOR_INFOBK + 1) as HBRUSH);
            SetTextColor(dc, GetSysColor(COLOR_INFOTEXT));
            SetBkMode(dc, TRANSPARENT as i32);
            let hint = wide("Paused · Drag an area");
            DrawTextW(
                dc,
                hint.as_ptr(),
                -1,
                &mut rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        FrameRect(dc, &rect, (COLOR_HIGHLIGHT + 1) as HBRUSH);
        InflateRect(&mut rect, -1, -1);
        FrameRect(dc, &rect, (COLOR_HIGHLIGHT + 1) as HBRUSH);
        EndPaint(hwnd, &paint);
        return 0;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
#[test]
fn f10_system_message_starts_and_toggles_overlay_once() {
    unsafe {
        let root = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide("").as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            640,
            480,
            0,
            0,
            GetModuleHandleW(null()),
            null(),
        );
        assert_ne!(root, 0);
        let (outgoing, _events) = std::sync::mpsc::channel();
        let config = json!({"pause_key":"F10"});
        let mut msg: MSG = std::mem::zeroed();
        msg.hwnd = root;
        msg.message = WM_SYSKEYDOWN;
        msg.wParam = 0x79;
        assert!(starts(&msg, &config));
        let mut overlay = Overlay::new(root, outgoing, 96).unwrap();
        overlay.configure(&config);
        let widgets = HashMap::new();
        assert!(overlay.pump(&msg, &widgets) && overlay.paused());
        msg.lParam = 1 << 30;
        assert!(!starts(&msg, &config));
        assert!(overlay.pump(&msg, &widgets) && overlay.paused());
        msg.lParam = 0;
        assert!(overlay.pump(&msg, &widgets) && !overlay.paused());
        drop(overlay);
        DestroyWindow(root);
    }
}

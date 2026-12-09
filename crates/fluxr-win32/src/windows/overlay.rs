//! Development-only native controls. The message pump owns capture, so clicks
//! selected for a report cannot also activate application controls.
use super::*;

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
    msg.message == WM_KEYDOWN
        && msg.wParam == pause_key(config).unwrap_or(VK_F12 as usize)
        && msg.lParam as usize & (1 << 30) == 0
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
    source: HWND,
    path: HWND,
    source_path: String,
    source_loaded: bool,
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
    visible: bool,
    paused: bool,
    capturing: bool,
    selecting: Option<POINT>,
    dragging: Option<POINT>,
    region: Value,
    components: Value,
    events: std::collections::VecDeque<String>,
    history_limit: usize,
    pause_key: usize,
    scale: f64,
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
            let font = CreateFontW(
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
            );
            let mut overlay = Box::new(Self {
                panel,
                outline,
                root,
                heading: 0,
                capture: 0,
                pause: 0,
                detail: 0,
                note: 0,
                source: 0,
                path: 0,
                source_path: String::new(),
                source_loaded: false,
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
                visible: false,
                paused: false,
                capturing: false,
                selecting: None,
                dragging: None,
                region: json!({"x":0,"y":0,"width":1,"height":1}),
                components: json!([]),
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
            overlay.detail = overlay.child(
                "EDIT",
                "Drag a region to inspect component IDs and bounds. Ctrl+Break cancels an active preview.",
                ES_MULTILINE as u32 | ES_READONLY as u32 | WS_VSCROLL,
                0,
                10,
                86,
                444,
                94,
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
            overlay.child("BUTTON", "Send report", 0, SEND, 294, 254, 160, 36);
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
            overlay.arrange();
            SetFocus(root);
            Ok(overlay)
        }
    }

    unsafe fn create_code_controls(&mut self) {
        if self.path != 0 {
            return;
        }
        self.path = self.child(
            "EDIT",
            &self.source_path,
            ES_AUTOHSCROLL as u32 | WS_BORDER,
            0,
            10,
            300,
            444,
            30,
        );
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
            338,
            444,
            142,
        );
        SendMessageW(self.source, EM_SETLIMITTEXT, 1024 * 1024, 0);
        self.preview = self.child("BUTTON", "Preview FluxR", 0, PREVIEW, 10, 488, 214, 36);
        EnableWindow(self.preview, 0);
        self.reload = self.child("BUTTON", "Reload bundle", 0, RELOAD, 234, 488, 220, 36);
    }

    unsafe fn child(
        &self,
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
        hwnd
    }

    pub(super) fn configure(&mut self, data: &Value) {
        if data["resume"] == true {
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
            unsafe {
                SendMessageW(self.note, EM_SETLIMITTEXT, limit.min(65536) as usize, 0);
            }
        }
        if let Some(path) = data["source_path"].as_str() {
            if self.source_path != path {
                self.source_path = path.to_owned();
                if self.path != 0 {
                    set_text(self.path, path);
                }
            }
        }
        if self.source != 0
            && let Some(source) = data["source"].as_str()
        {
            set_text(self.source, &source.replace('\n', "\r\n"));
            self.source_loaded = true;
            unsafe {
                EnableWindow(self.preview, 1);
            }
        }
        if let Some(status) = data["status"].as_str() {
            set_text(self.status, status);
        }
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
        let _ = self.outgoing.send(json!({"type":"dev_overlay","action":action,"paused":self.paused,
            "region":self.region,"components":self.components,"note":text(self.note),
            "source":if action=="preview" {Value::String(text(self.source).replace("\r\n", "\n"))} else {Value::Null},
            "source_path":if self.path==0 {self.source_path.clone()} else {text(self.path)},
            "target":if unsafe { SendMessageW(self.target,BM_GETCHECK,0,0) } == BST_CHECKED as isize { "overlay" } else { "app" }}));
    }

    pub(super) fn pump(&mut self, msg: &MSG, widgets: &HashMap<String, Widget>) -> bool {
        unsafe {
            if msg.message == WM_KEYDOWN && msg.wParam == self.pause_key {
                if msg.lParam as usize & (1 << 30) == 0 {
                    self.visible = !self.visible;
                    if self.visible {
                        self.paused = true;
                        set_text(self.pause, "Resume app");
                    }
                    if !self.visible {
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
                        self.arm_capture();
                        self.emit("open");
                        SetFocus(self.root);
                    } else {
                        SetFocus(self.root);
                    }
                }
                return true;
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
                            let mut components = Vec::new();
                            for (id, widget) in widgets {
                                if components.len() >= 512 {
                                    break;
                                }
                                if IsWindowVisible(widget.hwnd) == 0 {
                                    continue;
                                }
                                let mut r: RECT = std::mem::zeroed();
                                GetWindowRect(widget.hwnd, &mut r);
                                let mut p = POINT {
                                    x: r.left,
                                    y: r.top,
                                };
                                ScreenToClient(self.root, &mut p);
                                if p.x < x + w
                                    && p.y < y + h
                                    && p.x + r.right - r.left > x
                                    && p.y + r.bottom - r.top > y
                                {
                                    components.push(json!({"id":id,"kind":format!("{:?}",widget.spec.kind),"bounds":{"x":p.x,"y":p.y,"width":r.right-r.left,"height":r.bottom-r.top}}));
                                }
                            }
                            components.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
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
        ReleaseCapture();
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
    unsafe fn arrange(&self) {
        let s = |n: i32| (n as f64 * self.scale) as i32;
        for hwnd in [self.path, self.source, self.preview, self.reload] {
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
    if ((wp >> 16) & 0xffff) != BN_CLICKED as usize {
        return 0;
    }
    let o = &mut *ptr;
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
        ADVANCED => {
            o.advanced = !o.advanced;
            if o.advanced {
                o.create_code_controls();
                if !o.source_loaded {
                    o.emit("code");
                }
            }
            o.arrange();
        }
        PAUSE => {
            o.paused = !o.paused;
            set_text(o.pause, if o.paused { "Resume app" } else { "Pause app" });
            o.emit("pause");
        }
        SEND => {
            if SendMessageW(o.target, BM_GETCHECK, 0, 0) == BST_CHECKED as isize {
                o.select_overlay();
            }
            o.emit("send");
        }
        PREVIEW => o.emit("preview"),
        RELOAD => o.emit("reload"),
        KEYBOARD => {
            if o.keyboard_enabled {
                SetFocus(o.last_editor);
                if let Err(error) = crate::show_touch_keyboard(o.root) {
                    set_text(o.status, &error);
                }
            }
        }
        CLOSE => {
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

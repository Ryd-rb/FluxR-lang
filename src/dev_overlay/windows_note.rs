//! Modeless Windows note composer for native canvas/game hosts. Windows owns
//! editing, selection, clipboard, accessibility and IME composition.
#![allow(unsafe_op_in_unsafe_fn)]
use std::{ffi::c_void, ptr::null};
#[path = "windows_hotkey.rs"]
mod windows_hotkey;
use crate::dev_overlay::note_budget::NoteBudget;
type Hwnd = isize;
type Proc = unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize;
#[repr(C)]
struct Class {
    style: u32,
    proc: Option<Proc>,
    class_extra: i32,
    window_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu: *const u16,
    name: *const u16,
}
#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const Class) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: isize,
        instance: isize,
        param: *const c_void,
    ) -> Hwnd;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize;
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
    fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
    fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, count: i32) -> i32;
    fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    fn SendMessageW(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize;
    fn ShowWindow(hwnd: Hwnd, show: i32) -> i32;
    fn SetFocus(hwnd: Hwnd) -> Hwnd;
    fn EnableWindow(hwnd: Hwnd, enabled: i32) -> i32;
    fn GetActiveWindow() -> Hwnd;
    fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn GetDpiForWindow(hwnd: Hwnd) -> u32;
    fn GetKeyState(key: i32) -> i16;
    fn GetParent(hwnd: Hwnd) -> Hwnd;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out: u32,
        clip: u32,
        quality: u32,
        pitch: u32,
        name: *const u16,
    ) -> isize;
    fn DeleteObject(object: isize) -> i32;
}
#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(
        hwnd: Hwnd,
        proc: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize, usize, usize) -> isize>,
        id: usize,
        data: usize,
    ) -> i32;
    fn DefSubclassProc(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize;
}
#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmGetContext(window: Hwnd) -> isize;
    fn ImmReleaseContext(window: Hwnd, context: isize) -> i32;
    fn ImmGetCompositionStringW(
        context: isize,
        index: u32,
        buffer: *mut c_void,
        length: u32,
    ) -> i32;
}
unsafe fn composing(window: Hwnd) -> bool {
    let context = ImmGetContext(window);
    if context == 0 {
        return false;
    }
    let active = ImmGetCompositionStringW(context, 8, std::ptr::null_mut(), 0) > 0;
    ImmReleaseContext(window, context);
    active
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
fn text(hwnd: Hwnd) -> String {
    unsafe {
        let mut buf = vec![0; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}
pub enum Action {
    Draft(String),
    Send(String),
    Cancel(String),
}
struct State {
    edit: Hwnd,
    status: Hwnd,
    send: Hwnd,
    cancel: Hwnd,
    pause_key: usize,
    limit: usize,
    action: Option<Action>,
    edited: bool,
}
impl State {
    fn budget(&self) -> NoteBudget {
        NoteBudget::new(&text(self.edit), self.limit)
    }
    unsafe fn show_budget(&self) {
        let budget = self.budget();
        EnableWindow(self.send, i32::from(budget.valid()));
        SetWindowTextW(
            self.status,
            wide(&format!(
                "{} · Ctrl+Enter sends. Escape cancels.",
                budget.count()
            ))
            .as_ptr(),
        );
    }
}
pub struct Composer {
    window: Hwnd,
    state: Box<State>,
    font: isize,
}
impl Composer {
    /// Called only after an explicit selection or editor action, never at launch.
    pub fn new(initial: &str, limit: usize, pause_key: usize) -> Result<Self, String> {
        unsafe {
            let parent = GetActiveWindow();
            if parent == 0 {
                return Err("No active application window for the note composer".into());
            }
            let instance = GetModuleHandleW(null());
            let name = wide("FluxR.NativeNote.v1");
            let class = Class {
                style: 0,
                proc: Some(window_proc),
                class_extra: 0,
                window_extra: 0,
                instance,
                icon: 0,
                cursor: 0,
                background: 16,
                menu: null(),
                name: name.as_ptr(),
            };
            RegisterClassW(&class);
            let scale = GetDpiForWindow(parent).max(96) as f64 / 96.;
            let mut r = Rect::default();
            GetWindowRect(parent, &mut r);
            let scale = scale.min((r.right - r.left - 32).max(360) as f64 / 560.);
            let s = |n: i32| (n as f64 * scale) as i32;
            let window = CreateWindowExW(
                0x00000080,
                name.as_ptr(),
                wide("Describe the FluxR change").as_ptr(),
                0x00c00000 | 0x00080000 | 0x02000000,
                r.left + 16,
                r.top + 48,
                s(560),
                s(254),
                parent,
                0,
                instance,
                null(),
            );
            if window == 0 {
                return Err("Native note window creation failed".into());
            }
            let font = CreateFontW(
                -s(16),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Segoe UI").as_ptr(),
            );
            let child = |class: &str, label: &str, style: u32, id: usize, x, y, w, h| {
                let hwnd = CreateWindowExW(
                    0,
                    wide(class).as_ptr(),
                    wide(label).as_ptr(),
                    0x50010000 | style,
                    s(x),
                    s(y),
                    s(w),
                    s(h),
                    window,
                    id as isize,
                    instance,
                    null(),
                );
                SendMessageW(hwnd, 0x0030, font as usize, 1);
                hwnd
            };
            let edit = child(
                "EDIT",
                initial,
                0x00800000 | 0x00200000 | 0x0004 | 0x0040 | 0x1000,
                0,
                10,
                10,
                524,
                116,
            );
            let status = child(
                "STATIC",
                "Ctrl+Enter sends. Escape cancels.",
                0,
                0,
                10,
                134,
                524,
                26,
            );
            let send = child("BUTTON", "Send", 0, 1, 284, 168, 120, 40);
            let cancel = child("BUTTON", "Cancel", 0, 2, 414, 168, 120, 40);
            if [edit, status, send, cancel].contains(&0) {
                DestroyWindow(window);
                DeleteObject(font);
                return Err("Native note controls unavailable".into());
            }
            let mut state = Box::new(State {
                edit,
                status,
                send,
                cancel,
                pause_key,
                limit,
                action: None,
                edited: false,
            });
            let ptr = &mut *state as *mut State as isize;
            SetWindowLongPtrW(window, -21, ptr);
            SendMessageW(edit, 0x00c5, 1024 * 1024, 0);
            state.show_budget();
            for hwnd in [edit, send, cancel] {
                SetWindowSubclass(hwnd, Some(key_proc), 1, ptr as usize);
            }
            ShowWindow(window, 5);
            SetFocus(edit);
            Ok(Self {
                window,
                state,
                font,
            })
        }
    }
    pub fn poll(&mut self) -> Option<Action> {
        let edited = std::mem::take(&mut self.state.edited);
        self.state
            .action
            .take()
            .or_else(|| edited.then(|| Action::Draft(self.value())))
    }
    pub fn focus(&self) {
        unsafe {
            SetFocus(self.state.edit);
        }
    }
    pub fn window(&self) -> Hwnd {
        self.window
    }
    pub fn value(&self) -> String {
        text(self.state.edit)
    }
    pub fn status(&self, status: &str) {
        unsafe {
            SetWindowTextW(self.state.status, wide(status).as_ptr());
        }
    }
}
impl Drop for Composer {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.window, -21, 0);
            DestroyWindow(self.window);
            DeleteObject(self.font);
        }
    }
}
unsafe extern "system" fn window_proc(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize {
    let ptr = GetWindowLongPtrW(hwnd, -21) as *mut State;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    if msg == 0x0010 {
        (*ptr).action = Some(Action::Cancel(text((*ptr).edit)));
        return 0;
    }
    if msg == 0x0111 && wp >> 16 == 0x300 && lp == (*ptr).edit {
        (*ptr).edited = true;
        (*ptr).show_budget();
        return 0;
    }
    if msg == 0x0111 && wp >> 16 == 0 {
        match wp & 0xffff {
            1 if (*ptr).budget().valid() && !composing((*ptr).edit) => {
                (*ptr).action = Some(Action::Send(text((*ptr).edit)))
            }
            2 => (*ptr).action = Some(Action::Cancel(text((*ptr).edit))),
            _ => {}
        }
        return 0;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
unsafe extern "system" fn key_proc(
    hwnd: Hwnd,
    msg: u32,
    wp: usize,
    lp: isize,
    _id: usize,
    data: usize,
) -> isize {
    let state = data as *mut State;
    match windows_hotkey::hotkey(msg, wp, lp, (*state).pause_key) {
        windows_hotkey::Hotkey::Press => {
            (*state).action = Some(Action::Cancel(text((*state).edit)));
            return 0;
        }
        windows_hotkey::Hotkey::Consume => return 0,
        windows_hotkey::Hotkey::Pass => {}
    }
    if msg == 0x0100 {
        let controls = [(*state).edit, (*state).send, (*state).cancel];
        if wp == 0x1b {
            SendMessageW(GetParent(hwnd), 0x0111, 2, 0);
            return 0;
        }
        if wp == 0x0d && GetKeyState(0x11) < 0 && !composing(controls[0]) {
            SendMessageW(GetParent(hwnd), 0x0111, 1, 0);
            return 0;
        }
        if wp == 0x09 {
            let current = controls.iter().position(|h| *h == hwnd).unwrap_or(0);
            let next = if GetKeyState(0x10) < 0 {
                (current + 2) % 3
            } else {
                (current + 1) % 3
            };
            SetFocus(controls[next]);
            return 0;
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn composer_f10_system_message_cancels_once_with_draft() {
        unsafe {
            let edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("draft").as_ptr(),
                0,
                0,
                0,
                20,
                20,
                0,
                0,
                GetModuleHandleW(null()),
                null(),
            );
            assert_ne!(edit, 0);
            let mut state = State {
                edit,
                status: 0,
                send: 0,
                cancel: 0,
                pause_key: 0x79,
                limit: 4096,
                action: None,
                edited: false,
            };
            let data = (&mut state as *mut State) as usize;
            SetWindowLongPtrW(edit, -21, data as isize);
            state.limit = 4;
            SetWindowTextW(edit, wide("🙂é").as_ptr());
            window_proc(edit, 0x0111, 1, 0);
            assert!(state.action.is_none());
            assert_eq!(text(edit), "🙂é");
            SetWindowTextW(edit, wide("🙂").as_ptr());
            window_proc(edit, 0x0111, 1, 0);
            assert!(matches!(state.action.take(),Some(Action::Send(note)) if note=="🙂"));
            SetWindowTextW(edit, wide("draft").as_ptr());
            key_proc(edit, 0x0104, 0x79, 0, 0, data);
            assert!(matches!(state.action.take(),Some(Action::Cancel(draft)) if draft=="draft"));
            key_proc(edit, 0x0104, 0x79, 1 << 30, 0, data);
            key_proc(edit, 0x0105, 0x79, 0, 0, data);
            assert!(state.action.is_none());
            DestroyWindow(edit);
        }
    }
}

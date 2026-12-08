//! Windows 10+ desktop InputPane interop. Kept dependency-free so the native
//! game host can include this development-only helper without native controls.
use std::{ffi::c_void, ptr::null_mut};

#[repr(C)]
struct Guid {
    a: u32,
    b: u16,
    c: u16,
    d: [u8; 8],
}
const INTEROP: Guid = Guid {
    a: 0x75cf2c57,
    b: 0x9195,
    c: 0x4931,
    d: [0x83, 0x32, 0xf0, 0xb4, 0x09, 0xe9, 0x16, 0xaf],
};
const PANE2: Guid = Guid {
    a: 0x8a6b3f26,
    b: 0x7090,
    c: 0x4793,
    d: [0x94, 0x4c, 0xc3, 0xf2, 0xcd, 0xe2, 0x62, 0x76],
};
#[repr(C)]
struct Inspect {
    query: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    rest: [usize; 3],
}
#[repr(C)]
struct Interop {
    base: Inspect,
    get_for_window:
        unsafe extern "system" fn(*mut c_void, isize, *const Guid, *mut *mut c_void) -> i32,
}
#[repr(C)]
struct Pane {
    base: Inspect,
    try_show: unsafe extern "system" fn(*mut c_void, *mut u8) -> i32,
}
#[link(name = "runtimeobject")]
unsafe extern "system" {
    fn RoInitialize(kind: u32) -> i32;
    fn RoUninitialize();
    fn WindowsCreateString(text: *const u16, len: u32, out: *mut *mut c_void) -> i32;
    fn WindowsDeleteString(text: *mut c_void) -> i32;
    fn RoGetActivationFactory(class: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32;
}
#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        parent: isize,
        operation: *const u16,
        file: *const u16,
        args: *const u16,
        dir: *const u16,
        show: i32,
    ) -> isize;
}
struct Apartment(bool);
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { RoUninitialize() }
        }
    }
}
struct Object(*mut c_void);
impl Drop for Object {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let table = *(self.0 as *const *const Inspect);
                ((*table).release)(self.0);
            }
        }
    }
}
struct HString(*mut c_void);
impl Drop for HString {
    fn drop(&mut self) {
        unsafe {
            WindowsDeleteString(self.0);
        }
    }
}

fn input_pane(parent: isize) -> Result<(), String> {
    // Vtables and GUIDs match inputpaneinterop.h and windows.ui.viewmanagement.h
    // in the Windows SDK. All COM references and the apartment are balanced.
    unsafe {
        let hr = RoInitialize(0);
        if hr < 0 && hr as u32 != 0x80010106 {
            return Err(format!("RoInitialize: {hr:#x}"));
        }
        let _apartment = Apartment(hr >= 0);
        let class: Vec<u16> = "Windows.UI.ViewManagement.InputPane"
            .encode_utf16()
            .collect();
        let mut name = HString(null_mut());
        let hr = WindowsCreateString(class.as_ptr(), class.len() as u32, &mut name.0);
        if hr < 0 {
            return Err(format!("InputPane class: {hr:#x}"));
        }
        let mut factory = Object(null_mut());
        let hr = RoGetActivationFactory(name.0, &INTEROP, &mut factory.0);
        if hr < 0 {
            return Err(format!("InputPane interop: {hr:#x}"));
        }
        let table = *(factory.0 as *const *const Interop);
        let mut pane = Object(null_mut());
        let hr = ((*table).get_for_window)(factory.0, parent, &PANE2, &mut pane.0);
        if hr < 0 {
            return Err(format!("InputPane window: {hr:#x}"));
        }
        let table = *(pane.0 as *const *const Pane);
        let mut shown = 0u8;
        let hr = ((*table).try_show)(pane.0, &mut shown);
        if hr >= 0 && shown != 0 {
            Ok(())
        } else {
            Err(format!("Windows declined the touch keyboard ({hr:#x})"))
        }
    }
}

/// Request the Windows touch keyboard for a focused native EDIT. Windows can
/// decline when a hardware keyboard is attached; use its system input app as a
/// fallback. This does not inject keys or change machine keyboard settings.
pub fn show(parent: isize) -> Result<(), String> {
    match input_pane(parent) {
        Ok(()) => Ok(()),
        Err(reason) => {
            let uri: Vec<u16> = "ms-inputapp:\0".encode_utf16().collect();
            let operation: Vec<u16> = "open\0".encode_utf16().collect();
            let code = unsafe {
                ShellExecuteW(
                    parent,
                    operation.as_ptr(),
                    uri.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    4,
                )
            };
            if code > 32 {
                Ok(())
            } else {
                Err(format!("{reason}; system keyboard launch failed ({code})"))
            }
        }
    }
}

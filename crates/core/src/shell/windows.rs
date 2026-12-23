//! Windows shell calls. These never pass text through a command interpreter.
use std::{
    ffi::OsStr,
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    },
    UI::{
        Shell::{
            Common::ITEMIDLIST, SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteW,
        },
        WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL},
    },
};

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}
/// Shell extensions need COM in a single-threaded apartment, which runtime
/// threads must not become. Use a thread of its own.
fn with_shell(action: impl FnOnce() -> io::Result<()> + Send) -> io::Result<()> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                // SAFETY: initialization is balanced on this same thread.
                unsafe {
                    let started = CoInitializeEx(
                        null(),
                        (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                    );
                    let result = action();
                    if started >= 0 {
                        CoUninitialize();
                    }
                    result
                }
            })
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("The Windows shell call failed")))
    })
}

pub fn open_url(url: &str) -> io::Result<()> {
    let (verb, url) = (wide(OsStr::new("open")), wide(OsStr::new(url)));
    with_shell(|| {
        // SAFETY: both strings are NUL-terminated and live. The result is a
        // status code, not a handle; values up to 32 are errors.
        let status = unsafe {
            ShellExecuteW(
                null_mut(),
                verb.as_ptr(),
                url.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if status > 32 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(status as i32))
        }
    })
}

pub fn reveal(path: &Path) -> io::Result<()> {
    let name = wide(path.as_os_str());
    with_shell(|| {
        let failed = |code| Err(io::Error::from_raw_os_error(code));
        let mut item: *mut ITEMIDLIST = null_mut();
        // SAFETY: the name is NUL-terminated; success returns one allocation
        // that is released below. Passing the item itself selects it.
        unsafe {
            let parsed = SHParseDisplayName(name.as_ptr(), null_mut(), &mut item, 0, null_mut());
            if parsed < 0 {
                return failed(parsed);
            }
            let opened = SHOpenFolderAndSelectItems(item, 0, null(), 0);
            CoTaskMemFree(item.cast());
            if opened < 0 { failed(opened) } else { Ok(()) }
        }
    })
}

/// A message box for problems that prevent the window from opening.
pub fn show_error(title: &str, text: &str) {
    let (title, text) = (wide(OsStr::new(title)), wide(OsStr::new(text)));
    // SAFETY: both strings are NUL-terminated and live until the box closes.
    unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
}

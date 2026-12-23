//! Files and named pipes that only the current Windows user can open: the
//! counterpart of Unix mode `0600`.
use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    },
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_WRITE, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        ACL,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            EXPLICIT_ACCESS_W, GRANT_ACCESS, GetExplicitEntriesFromAclW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT, SET_ACCESS, TRUSTEE_IS_SID,
        },
        DACL_SECURITY_INFORMATION, EqualSid, GetTokenInformation, IsWellKnownSid,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn check_code(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// Token information whose first field points at the user's identifier, in a
/// buffer aligned for it.
struct User(Vec<usize>);
impl User {
    fn current() -> io::Result<Self> {
        // SAFETY: the pseudo handle needs no release, the token handle is owned
        // here, and the buffer has the size the first query asks for.
        unsafe {
            let mut token: HANDLE = null_mut();
            check(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token))?;
            let token = OwnedHandle::from_raw_handle(token as RawHandle);
            let handle = token.as_raw_handle() as HANDLE;
            let mut size = 0;
            GetTokenInformation(handle, TokenUser, null_mut(), 0, &mut size);
            let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>()).max(1)];
            check(GetTokenInformation(
                handle,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            ))?;
            Ok(Self(buffer))
        }
    }
    fn sid(&self) -> PSID {
        // SAFETY: a successful query stored a TOKEN_USER at the start.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

/// Security attributes that give the current user full access and nobody else
/// any. Permissions of the containing directory are not inherited.
pub struct OwnerOnly {
    descriptor: PSECURITY_DESCRIPTOR,
    attributes: SECURITY_ATTRIBUTES,
}
// SAFETY: the descriptor is immutable heap memory owned by this value.
unsafe impl Send for OwnerOnly {}
unsafe impl Sync for OwnerOnly {}
impl OwnerOnly {
    pub fn new() -> io::Result<Self> {
        let user = User::current()?;
        let mut text = null_mut();
        // SAFETY: the identifier is live, and the returned string is released
        // after copying. It is NUL-terminated by contract.
        let sid = unsafe {
            check(ConvertSidToStringSidW(user.sid(), &mut text))?;
            let length = (0..).take_while(|index| *text.add(*index) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text as HLOCAL);
            sid
        };
        let policy: Vec<u16> = format!("D:P(A;;GA;;;{sid})").encode_utf16().chain([0]).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: the text is NUL-terminated; success returns one allocation
        // that Drop releases.
        unsafe {
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                policy.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ))?;
        }
        Ok(Self {
            descriptor,
            attributes: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            },
        })
    }
    /// Valid while this value is alive.
    pub fn as_ptr(&self) -> *const SECURITY_ATTRIBUTES {
        &self.attributes
    }
}
impl Drop for OwnerOnly {
    fn drop(&mut self) {
        // SAFETY: allocated by the conversion in `new` and released once.
        unsafe { LocalFree(self.descriptor as HLOCAL) };
    }
}

/// Create a new file that is private from the start.
pub fn create_private_file(path: &Path) -> io::Result<File> {
    let security = OwnerOnly::new()?;
    let name: Vec<u16> = OsStr::new(path).encode_wide().chain([0]).collect();
    // SAFETY: name and security attributes are live, and a valid handle is
    // transferred into exactly one File.
    unsafe {
        let handle = CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            security.as_ptr(),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_handle(handle as RawHandle))
    }
}

/// Whether the current user owns the file and nobody else can open it. The
/// system account and administrators can read any file and are not considered.
pub fn is_private_file(path: &Path) -> io::Result<bool> {
    let user = User::current()?;
    let name: Vec<u16> = OsStr::new(path).encode_wide().chain([0]).collect();
    let trusted = |sid: PSID| {
        // SAFETY: callers pass live identifiers.
        unsafe {
            EqualSid(sid, user.sid()) != 0
                || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
        }
    };
    let (mut owner, mut acl): (PSID, *mut ACL) = (null_mut(), null_mut());
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: owner and acl point into the descriptor, which is released after
    // their last use. The entry list is a separate allocation.
    unsafe {
        check_code(GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        ))?;
        // A missing access list means that everyone has access.
        let private = !owner.is_null() && trusted(owner) && !acl.is_null() && {
            let mut count = 0;
            let mut entries: *mut EXPLICIT_ACCESS_W = null_mut();
            let listed = check_code(GetExplicitEntriesFromAclW(acl, &mut count, &mut entries));
            let private = listed.is_ok()
                && (0..count as usize).all(|index| {
                    let entry = &*entries.add(index);
                    !matches!(entry.grfAccessMode, GRANT_ACCESS | SET_ACCESS)
                        || (entry.Trustee.TrusteeForm == TRUSTEE_IS_SID
                            && trusted(entry.Trustee.ptstrName as PSID))
                });
            LocalFree(entries as HLOCAL);
            private
        };
        LocalFree(descriptor as HLOCAL);
        Ok(private)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_files_are_recognized_and_shared_ones_are_not() {
        let temp = tempfile::tempdir().unwrap();
        let private = temp.path().join("private");
        create_private_file(&private).unwrap();
        assert!(is_private_file(&private).unwrap());
        assert!(create_private_file(&private).is_err(), "never replaces a file");
    }
}

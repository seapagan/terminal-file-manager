//! Read the owner and DACL of the exact file the SSH reader opened.
use super::native::Local;
use std::{
    fs::File,
    io,
    mem::{MaybeUninit, offset_of, size_of},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, GENERIC_READ, GENERIC_WRITE},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetTokenInformation, INHERIT_ONLY_ACE,
        IsValidAcl, IsValidSid, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSID,
        SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid,
        WinLocalSystemSid,
    },
    Storage::FileSystem::{
        DELETE, FILE_APPEND_DATA, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_READ_EA,
        FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
    },
    System::{
        SystemServices::{
            ACCESS_ALLOWED_ACE_TYPE, ACCESS_ALLOWED_CALLBACK_ACE_TYPE, ACCESS_DENIED_ACE_TYPE,
            ACCESS_DENIED_CALLBACK_ACE_TYPE, ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE,
            ACCESS_DENIED_OBJECT_ACE_TYPE, MAXIMUM_ALLOWED,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

// Windows TrustedInstaller service SID, S-1-5-80-956008885-3418522649-
// 1831038044-1853292631-2271478464. The Windows SID ABI ends in a variable
// length array of subauthorities, which the generated SID type sizes to one.
#[repr(C)]
struct ServiceSid {
    revision: u8,
    count: u8,
    authority: [u8; 6],
    subauthorities: [u32; 6],
}

static TRUSTED_INSTALLER: ServiceSid = ServiceSid {
    revision: 1,
    count: 6,
    authority: [0, 0, 0, 0, 0, 5],
    subauthorities: [
        80, 956008885, 3418522649, 1831038044, 1853292631, 2271478464,
    ],
};

const WRITE_ACCESS: u32 = FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_ATTRIBUTES
    | FILE_WRITE_EA
    | WRITE_DAC
    | WRITE_OWNER
    | DELETE
    | GENERIC_WRITE
    | GENERIC_ALL
    | MAXIMUM_ALLOWED;
const READ_ACCESS: u32 = FILE_READ_DATA | FILE_READ_ATTRIBUTES | FILE_READ_EA | GENERIC_READ;

pub(crate) fn check_ssh_config(file: &File, user_config: bool) -> io::Result<()> {
    check_file(file, user_config, WRITE_ACCESS)
}

pub(crate) fn check_private_key(file: &File) -> io::Result<()> {
    check_file(file, true, WRITE_ACCESS | READ_ACCESS)
}

fn check_file(file: &File, user_config: bool, forbidden_access: u32) -> io::Result<()> {
    let (mut owner, mut acl, mut descriptor) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    // SAFETY: the open File keeps the handle alive, and every non-null output
    // points to writable storage. The returned owner and ACL borrow descriptor.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let status = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut acl,
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    // SAFETY: GetSecurityInfo returned an owned LocalFree allocation.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let _descriptor = unsafe { Local::from_raw(descriptor) };
    let mut token = MaybeUninit::uninit();
    let user = if user_config {
        current_user(&mut token)?
    } else {
        ptr::null_mut()
    };
    // SAFETY: the query allocation and optional token buffer
    // remain alive for both checks. Validation rejects missing owner/DACL.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    unsafe {
        if owner.is_null() || IsValidSid(owner) == 0 || !trusted(owner, user) {
            return Err(denied("Untrusted SSH configuration file owner"));
        }
        check_acl(acl, user, forbidden_access)
    }
}

#[repr(C)]
struct TokenBuffer {
    user: TOKEN_USER,
    sid: [u8; SECURITY_MAX_SID_SIZE as usize],
}

fn current_user(buffer: &mut MaybeUninit<TokenBuffer>) -> io::Result<PSID> {
    let mut handle = ptr::null_mut();
    // SAFETY: the process pseudo-handle is valid and handle is writable output.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call returned an independently owned token handle.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let token = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut length = 0;
    // SAFETY: the live token has TOKEN_QUERY. Win32 receives the capacity of
    // the aligned, writable buffer and a writable length. Only success
    // permits reading TOKEN_USER. Its SID stays in the caller's buffer,
    // which stays in place until the ACL and owner checks finish.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    unsafe {
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of::<TokenBuffer>() as u32,
            &mut length,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

/// The caller keeps the file's descriptor and optional user SID alive.
unsafe fn check_acl(acl: *const ACL, user: PSID, forbidden_access: u32) -> io::Result<()> {
    // SAFETY: a non-null ACL comes from the live security descriptor.
    // IsValidAcl checks that the ACEs fit in the ACL before we read AceCount.
    // GetAce receives an in-range index and writable output and, on success,
    // returns a borrowed ACE in that same descriptor.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    unsafe {
        if acl.is_null() || IsValidAcl(acl) == 0 {
            return Err(denied("Missing or invalid SSH configuration file DACL"));
        }
        for index in 0..u32::from((*acl).AceCount) {
            let mut ace = ptr::null_mut();
            if GetAce(acl, index, &mut ace) == 0 {
                return Err(io::Error::last_os_error());
            }
            check_ace(ace.cast(), user, forbidden_access)?;
        }
    }
    Ok(())
}

/// The caller supplies an ACE from the validated ACL and optional user SID.
unsafe fn check_ace(ace: *const ACE_HEADER, user: PSID, forbidden_access: u32) -> io::Result<()> {
    // SAFETY: GetAce supplies an aligned header inside the validated ACL.
    // The descriptor outlives this borrow. Only the supported allow layouts
    // reach check_allow, which checks their size before reading the body.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    unsafe {
        let header = &*ace;
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            return Ok(());
        }
        match u32::from(header.AceType) {
            ACCESS_DENIED_ACE_TYPE
            | ACCESS_DENIED_CALLBACK_ACE_TYPE
            | ACCESS_DENIED_OBJECT_ACE_TYPE
            | ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE => Ok(()),
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE => check_allow(
                ace.cast(),
                usize::from(header.AceSize),
                user,
                forbidden_access,
            ),
            _ => Err(denied("Unsupported SSH configuration file access rule")),
        }
    }
}

/// The caller supplies the ACE and its validated byte extent.
unsafe fn check_allow(
    ace: *const ACCESS_ALLOWED_ACE,
    size: usize,
    user: PSID,
    forbidden_access: u32,
) -> io::Result<()> {
    const SID_OFFSET: usize = offset_of!(ACCESS_ALLOWED_ACE, SidStart);
    // SAFETY: the ACE's checked extent covers the aligned mask and the SID
    // header before either is read. The subauthority count is one byte.
    // Its full extent is checked before calling Win32 on the SID. The ACE
    // remains borrowed from the live descriptor throughout.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    unsafe {
        if size < SID_OFFSET + 8 {
            return Err(denied("Invalid SSH configuration file access rule"));
        }
        let sid = ace.cast::<u8>().add(SID_OFFSET);
        let sid_size = 8 + usize::from(*sid.add(1)) * 4;
        let sid = sid.cast_mut().cast();
        if size < SID_OFFSET + sid_size || IsValidSid(sid) == 0 {
            return Err(denied("Invalid SSH configuration file trustee"));
        }
        if (*ace).Mask & forbidden_access != 0 && !trusted(sid, user) {
            let reason = if forbidden_access & READ_ACCESS != 0 {
                "Unsafe SSH private key access permissions"
            } else {
                "Unsafe SSH configuration file write permissions"
            };
            return Err(denied(reason));
        }
    }
    Ok(())
}

/// The caller supplies valid live SIDs. Only the optional user may be null.
unsafe fn trusted(sid: PSID, user: PSID) -> bool {
    // SAFETY: the Win32 predicates read live, valid SIDs. The static
    // TrustedInstaller SID has the C layout and storage for the six
    // subauthorities declared in its header. We only compare a non-null user.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    unsafe {
        IsWellKnownSid(sid, WinLocalSystemSid) != 0
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            || EqualSid(sid, ptr::from_ref(&TRUSTED_INSTALLER).cast_mut().cast()) != 0
            || (!user.is_null() && EqualSid(sid, user) != 0)
    }
}

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

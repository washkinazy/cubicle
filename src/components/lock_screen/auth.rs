use std::{
    cell::RefCell,
    ffi::{CStr, CString, OsStr, c_char, c_int, c_void},
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
    ptr::{self, NonNull},
    slice,
};

use libloading::Library;

use crate::config::Result;

// Linux-PAM application ABI. The response limit includes the trailing NUL.
const PAM_SUCCESS: c_int = 0;
const PAM_SYSTEM_ERR: c_int = 4;
const PAM_BUF_ERR: c_int = 5;
const PAM_PERM_DENIED: c_int = 6;
const PAM_CONV_ERR: c_int = 19;
const PAM_DISALLOW_NULL_AUTHTOK: c_int = 1;
const PAM_USER: c_int = 2;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_MAX_NUM_MSG: usize = 32;
const MAX_PASSWORD_BYTES: usize = 511;
const PAM_DIRECTORY: &str = "/etc/pam.d";

#[repr(C)]
struct PamHandle {
    _opaque: [u8; 0],
}

#[repr(C)]
struct PamMessage {
    style: c_int,
    text: *const c_char,
}

#[repr(C)]
struct PamResponse {
    text: *mut c_char,
    return_code: c_int,
}

#[repr(C)]
struct PamConversation {
    callback: unsafe extern "C" fn(
        c_int,
        *const *const PamMessage,
        *mut *mut PamResponse,
        *mut c_void,
    ) -> c_int,
    data: *mut c_void,
}

type Start = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const PamConversation,
    *mut *mut PamHandle,
) -> c_int;
type Check = unsafe extern "C" fn(*mut PamHandle, c_int) -> c_int;
type GetItem = unsafe extern "C" fn(*const PamHandle, c_int, *mut *const c_void) -> c_int;

struct Pam {
    start: Start,
    authenticate: Check,
    check_account: Check,
    get_item: GetItem,
    end: Check,
    // Keep the library loaded for the lifetime of the copied symbol pointers.
    _library: Library,
}

impl Pam {
    fn load() -> Result<Self> {
        // SAFETY: Load Linux-PAM's runtime SONAME and use the function
        // signatures from its public application ABI. Keep the handle alive.
        unsafe {
            let library = Library::new("libpam.so.0")?;
            Ok(Self {
                start: *library.get(b"pam_start\0")?,
                authenticate: *library.get(b"pam_authenticate\0")?,
                check_account: *library.get(b"pam_acct_mgmt\0")?,
                get_item: *library.get(b"pam_get_item\0")?,
                end: *library.get(b"pam_end\0")?,
                _library: library,
            })
        }
    }

    fn start(
        &self,
        service: &CStr,
        user: &CStr,
        conversation: &RefCell<Conversation>,
    ) -> std::result::Result<NonNull<PamHandle>, c_int> {
        let callbacks = PamConversation {
            callback: password_reply,
            data: ptr::from_ref(conversation).cast_mut().cast(),
        };
        let mut handle = ptr::null_mut();
        // SAFETY: The strings and callback are valid for pam_start. PAM copies
        // the callback descriptor. The caller keeps its data alive through pam_end.
        let status =
            unsafe { (self.start)(service.as_ptr(), user.as_ptr(), &callbacks, &mut handle) };
        if status == PAM_SUCCESS {
            NonNull::new(handle).ok_or(PAM_SYSTEM_ERR)
        } else {
            Err(status)
        }
    }

    fn check(&self, handle: NonNull<PamHandle>, check: Check) -> c_int {
        // SAFETY: The handle was returned by pam_start and is live until pam_end.
        unsafe { check(handle.as_ptr(), PAM_DISALLOW_NULL_AUTHTOK) }
    }

    fn same_user(&self, handle: NonNull<PamHandle>, user: &CStr) -> bool {
        let mut item = ptr::null();
        // SAFETY: The live handle owns a NUL-terminated PAM_USER value if the
        // lookup succeeds and returns a non-null value. Compare before any PAM call.
        unsafe {
            (self.get_item)(handle.as_ptr(), PAM_USER, &mut item) == PAM_SUCCESS
                && !item.is_null()
                && CStr::from_ptr(item.cast()) == user
        }
    }

    fn end(&self, handle: NonNull<PamHandle>, status: c_int) -> c_int {
        // SAFETY: pam_end consumes a live handle exactly once.
        unsafe { (self.end)(handle.as_ptr(), status) }
    }
}

pub(super) struct Auth {
    service: &'static CStr,
    user: CString,
    pam: Pam,
}

impl Auth {
    pub(super) fn prepare() -> Result<Self> {
        // SAFETY: getuid and geteuid take no arguments and are thread-safe.
        let (uid, effective_uid) = unsafe { (libc::getuid(), libc::geteuid()) };
        if uid == 0 || uid != effective_uid {
            return Err("the Cubicle lock screen requires an unprivileged user process".into());
        }

        let service = select_policy(Path::new(PAM_DIRECTORY), 0)?;

        // SAFETY: PR_SET_DUMPABLE uses a single integer argument. Disabling
        // dumps only affects this dedicated process and limits exposure of
        // passwords and PAM's process-local copies.
        let status = unsafe {
            libc::prctl(
                libc::PR_SET_DUMPABLE,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            )
        };
        if status != 0 {
            return Err(io::Error::last_os_error().into());
        }

        let user = username(uid)?;
        let pam = Pam::load().map_err(|error| format!("cannot load Linux-PAM: {error}"))?;
        let conversation = RefCell::new(Conversation::default());
        let handle = pam.start(service, &user, &conversation).map_err(|code| {
            format!("cannot initialize the Cubicle PAM service (PAM status {code})")
        })?;
        // This loads the policy before locking without attempting authentication.
        if pam.end(handle, PAM_SUCCESS) != PAM_SUCCESS {
            return Err("cannot close the Cubicle PAM preflight transaction".into());
        }
        Ok(Self { service, user, pam })
    }

    pub(super) fn verify(&self, password: Password) -> bool {
        if password.is_empty() {
            return false;
        }
        let conversation = RefCell::new(Conversation {
            password,
            used_password: false,
            failed: false,
        });
        let Ok(handle) = self.pam.start(self.service, &self.user, &conversation) else {
            return false;
        };
        let mut status = self.pam.check(handle, self.pam.authenticate);
        let answered = {
            let mut state = conversation.borrow_mut();
            state.password.clear();
            state.used_password && !state.failed
        };
        if status == PAM_SUCCESS {
            if answered && self.pam.same_user(handle, &self.user) {
                status = self.pam.check(handle, self.pam.check_account);
            } else {
                status = PAM_PERM_DENIED;
            }
        }
        if status == PAM_SUCCESS
            && (conversation.borrow().failed || !self.pam.same_user(handle, &self.user))
        {
            status = PAM_PERM_DENIED;
        }
        self.pam.end(handle, status) == PAM_SUCCESS
            && status == PAM_SUCCESS
            && !conversation.borrow().failed
    }
}

fn select_policy(directory: &Path, trusted_uid: libc::uid_t) -> Result<&'static CStr> {
    for service in [c"cubicle", c"password-auth"] {
        let path = directory.join(OsStr::from_bytes(service.to_bytes()));
        let entry = match fs::symlink_metadata(&path) {
            Ok(entry) => entry,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!("cannot read PAM policy {}: {error}", path.display()).into());
            }
        };
        // An explicit dangling symlink is a policy error. In particular, it
        // must not make a broken Cubicle override look absent.
        let target = fs::metadata(&path)
            .map_err(|error| format!("cannot read PAM policy {}: {error}", path.display()))?;
        if !target.is_file()
            || target.len() == 0
            || entry.uid() != trusted_uid
            || target.uid() != trusted_uid
            || target.mode() & 0o022 != 0
        {
            return Err(format!(
                "{} must resolve to a nonempty root-owned PAM policy with no group or other write access",
                path.display()
            )
            .into());
        }
        return Ok(service);
    }
    Err(format!(
        "no PAM policy found for the lock screen; install {}/cubicle",
        directory.display()
    )
    .into())
}

fn username(uid: libc::uid_t) -> Result<CString> {
    // NSS backends can need more room than the common local passwd entry.
    for size in [4096, 16_384, 65_536, 262_144, 1_048_576] {
        let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut buffer = vec![0_u8; size];
        let mut found = ptr::null_mut();
        // SAFETY: The record and result pointers are writable and buffer covers
        // the supplied length. Successful name fields borrow from that buffer.
        let status = unsafe {
            libc::getpwuid_r(
                uid,
                record.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        match status {
            0 if !found.is_null() => {
                // SAFETY: On success, a non-null found points to the populated
                // record. pw_name, if non-null, is a C string in the live buffer.
                let name = unsafe { (*found).pw_name };
                if !name.is_null() {
                    let name = unsafe { CStr::from_ptr(name) };
                    if !name.is_empty() {
                        return Ok(name.to_owned());
                    }
                }
                break;
            }
            0 => break,
            libc::ERANGE => continue,
            error => return Err(io::Error::from_raw_os_error(error).into()),
        }
    }
    Err("cannot resolve a login name for the current UID".into())
}

pub(super) struct Password {
    // A fixed heap allocation avoids copies when moving the input to the worker.
    bytes: Box<[u8; MAX_PASSWORD_BYTES]>,
    size: usize,
}

impl Default for Password {
    fn default() -> Self {
        Self {
            bytes: Box::new([0; MAX_PASSWORD_BYTES]),
            size: 0,
        }
    }
}

impl Password {
    pub(super) fn push(&mut self, character: char) {
        if character.is_control() || self.size + character.len_utf8() > MAX_PASSWORD_BYTES {
            return;
        }
        let end = self.size + character.len_utf8();
        character.encode_utf8(&mut self.bytes[self.size..end]);
        self.size = end;
    }

    pub(super) fn pop(&mut self) {
        if self.is_empty() {
            return;
        }
        let end = self.size;
        self.size -= 1;
        while self.bytes[self.size] & 0xc0 == 0x80 {
            self.size -= 1;
        }
        wipe(&mut self.bytes[self.size..end]);
    }

    pub(super) fn clear(&mut self) {
        wipe(&mut self.bytes[..self.size]);
        self.size = 0;
    }

    pub(super) fn len(&self) -> usize {
        self.bytes[..self.size]
            .iter()
            .filter(|&&byte| byte & 0xc0 != 0x80)
            .count()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.size == 0
    }

    #[cfg(test)]
    pub(super) fn fixture_matches(&self, expected: &[u8]) -> bool {
        &self.bytes[..self.size] == expected
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        self.clear();
    }
}

fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: Every byte is uniquely borrowed. Volatile writes keep the
        // erasure observable even when the allocation is about to be freed.
        unsafe { ptr::write_volatile(byte, 0) };
    }
}

#[derive(Default)]
struct Conversation {
    password: Password,
    used_password: bool,
    failed: bool,
}

unsafe extern "C" fn password_reply(
    count: c_int,
    messages: *const *const PamMessage,
    responses: *mut *mut PamResponse,
    data: *mut c_void,
) -> c_int {
    if !responses.is_null() {
        // SAFETY: The PAM caller supplies one writable response-array pointer.
        unsafe { *responses = ptr::null_mut() };
    }
    // SAFETY: The data pointer, when present, was set in Pam::start and refers
    // to a live RefCell<Conversation>. PAM invokes this callback synchronously
    // on the transaction's thread.
    let Some(state) = (unsafe { data.cast::<RefCell<Conversation>>().as_ref() }) else {
        return PAM_CONV_ERR;
    };
    let Ok(mut conversation) = state.try_borrow_mut() else {
        return PAM_CONV_ERR;
    };
    if conversation.failed {
        return PAM_CONV_ERR;
    }
    // SAFETY: The callback ABI supplies count readable message pointers and a
    // location for the response-array pointer. answer checks sizes and nulls.
    let status = unsafe { conversation.answer(count, messages, responses) };
    conversation.failed |= status != PAM_SUCCESS;
    status
}

impl Conversation {
    unsafe fn answer(
        &mut self,
        count: c_int,
        messages: *const *const PamMessage,
        responses: *mut *mut PamResponse,
    ) -> c_int {
        let Ok(count) = usize::try_from(count) else {
            return PAM_CONV_ERR;
        };
        if !(1..=PAM_MAX_NUM_MSG).contains(&count) || messages.is_null() || responses.is_null() {
            return PAM_CONV_ERR;
        }

        let mut prompt = None;
        // SAFETY: Linux-PAM supplies an array of count message pointers. Check
        // each one for null before reading its style. Ignore module text.
        for (index, &message) in unsafe { slice::from_raw_parts(messages, count) }
            .iter()
            .enumerate()
        {
            let Some(message) = (unsafe { message.as_ref() }) else {
                return PAM_CONV_ERR;
            };
            match message.style {
                PAM_ERROR_MSG | PAM_TEXT_INFO => {}
                PAM_PROMPT_ECHO_OFF
                    if prompt.is_none() && !self.used_password && !self.password.is_empty() =>
                {
                    prompt = Some(index);
                }
                _ => return PAM_CONV_ERR,
            }
        }

        // SAFETY: After validation, allocate response storage using libc so
        // Linux-PAM can release it. Zeroes initialize null pointers and retcodes.
        let replies =
            unsafe { libc::calloc(count, size_of::<PamResponse>()).cast::<PamResponse>() };
        if replies.is_null() {
            return PAM_BUF_ERR;
        }
        if let Some(index) = prompt {
            let size = self.password.size;
            // SAFETY: Allocate size bytes plus a NUL. On allocation failure no
            // password has been copied. After copying, ownership passes to PAM.
            unsafe {
                let reply = libc::calloc(size + 1, 1).cast::<c_char>();
                if reply.is_null() {
                    libc::free(replies.cast());
                    return PAM_BUF_ERR;
                }
                ptr::copy_nonoverlapping(self.password.bytes.as_ptr(), reply.cast(), size);
                (*replies.add(index)).text = reply;
            }
            self.password.clear();
            self.used_password = true;
        }
        // SAFETY: The validated writable output now receives the new allocation.
        unsafe { *responses = replies };
        PAM_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn policy_prefers_cubicle_and_accepts_a_trusted_password_auth_symlink() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let uid = fs::metadata(directory.path())?.uid();
        let target = directory.path().join("distro-policy");
        fs::write(&target, "policy fixture")?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644))?;
        symlink(&target, directory.path().join("password-auth"))?;
        assert_eq!(select_policy(directory.path(), uid)?, c"password-auth");

        let policy = directory.path().join("cubicle");
        fs::write(&policy, "override fixture")?;
        fs::set_permissions(&policy, fs::Permissions::from_mode(0o644))?;
        assert_eq!(select_policy(directory.path(), uid)?, c"cubicle");
        Ok(())
    }

    #[test]
    fn invalid_cubicle_policy_never_falls_back_to_password_auth() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let uid = fs::metadata(directory.path())?.uid();
        let fallback = directory.path().join("password-auth");
        fs::write(&fallback, "fallback fixture")?;
        fs::set_permissions(&fallback, fs::Permissions::from_mode(0o644))?;

        let policy = directory.path().join("cubicle");
        symlink("missing-policy", &policy)?;
        assert!(select_policy(directory.path(), uid).is_err());
        fs::remove_file(&policy)?;
        fs::write(&policy, "writable fixture")?;
        fs::set_permissions(&policy, fs::Permissions::from_mode(0o664))?;
        assert!(select_policy(directory.path(), uid).is_err());
        Ok(())
    }

    #[test]
    fn password_edits_clear_removed_bytes_and_respect_utf8_boundaries() {
        let mut password = Password::default();
        for _ in 0..MAX_PASSWORD_BYTES - 2 {
            password.push('a');
        }
        password.push('日');
        password.push('é');
        password.push('\0');
        assert_eq!(password.size, MAX_PASSWORD_BYTES);
        assert_eq!(password.len(), MAX_PASSWORD_BYTES - 1);

        password.pop();
        assert_eq!(password.size, MAX_PASSWORD_BYTES - 2);
        assert_eq!(&password.bytes[password.size..], &[0, 0]);
        password.clear();
        assert!(password.is_empty());
        assert!(password.bytes.iter().all(|&byte| byte == 0));
    }

    fn conversation() -> RefCell<Conversation> {
        let mut state = Conversation::default();
        for byte in "test-only".chars() {
            state.password.push(byte);
        }
        RefCell::new(state)
    }

    fn reply(state: &RefCell<Conversation>, styles: &[c_int]) -> (c_int, *mut PamResponse) {
        let messages = styles
            .iter()
            .map(|style| PamMessage {
                style: *style,
                text: c"test prompt".as_ptr(),
            })
            .collect::<Vec<_>>();
        let pointers = messages.iter().map(ptr::from_ref).collect::<Vec<_>>();
        let mut responses = ptr::null_mut();
        // SAFETY: All pointers refer to live values kept here through the callback.
        let result = unsafe {
            password_reply(
                pointers.len() as c_int,
                pointers.as_ptr(),
                &mut responses,
                ptr::from_ref(state).cast_mut().cast(),
            )
        };
        (result, responses)
    }

    #[test]
    fn conversation_supplies_one_hidden_password_and_erases_its_copy() {
        let state = conversation();
        let (result, responses) = reply(&state, &[PAM_TEXT_INFO, PAM_PROMPT_ECHO_OFF]);
        assert_eq!(result, PAM_SUCCESS);
        assert!(!responses.is_null());
        // SAFETY: A successful two-message call allocates exactly two responses.
        // The test acts as the PAM caller and releases both allocations.
        unsafe {
            assert!((*responses).text.is_null());
            let secret = (*responses.add(1)).text;
            assert_eq!(CStr::from_ptr(secret), c"test-only");
            wipe(slice::from_raw_parts_mut(
                secret.cast(),
                c"test-only".count_bytes(),
            ));
            libc::free(secret.cast());
            libc::free(responses.cast());
        }
        assert!(state.borrow().password.is_empty());
        assert!(state.borrow().used_password);

        let (result, responses) = reply(&state, &[PAM_PROMPT_ECHO_OFF]);
        assert_eq!(result, PAM_CONV_ERR);
        assert!(responses.is_null());
        assert!(state.borrow().failed);
    }

    #[test]
    fn conversation_rejects_unknown_and_multiple_prompts_without_allocating() {
        for styles in [&[2][..], &[PAM_PROMPT_ECHO_OFF, PAM_PROMPT_ECHO_OFF], &[]] {
            let state = conversation();
            let (result, responses) = reply(&state, styles);
            assert_eq!(result, PAM_CONV_ERR);
            assert!(responses.is_null());
            assert!(state.borrow().failed);
            assert!(!state.borrow().used_password);
        }
    }
}

//! Switching and identifying input methods through the Text Services Framework.

use anyhow::{Result, bail};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, HWND, LPARAM, STILL_ACTIVE, WPARAM,
};
use windows::Win32::Globalization::{
    GetLocaleInfoEx, LCIDToLocaleName, LOCALE_SNATIVELANGUAGENAME,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ACTIVATE_KEYBOARD_LAYOUT_FLAGS, ActivateKeyboardLayout, GetKeyboardLayout,
    GetKeyboardLayoutList, HKL,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD, ITfInputProcessorProfileMgr,
    ITfInputProcessorProfiles, TF_INPUTPROCESSORPROFILE, TF_IPP_FLAG_ENABLED, TF_IPPMF_FORSESSION,
    TF_PROFILETYPE_INPUTPROCESSOR,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, IsWindow, PostMessageW,
    SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    WM_INPUTLANGCHANGEREQUEST,
};
use windows::core::{GUID, PCWSTR, PWSTR};

use super::init_com;
use crate::debug;
use crate::protocol::mingkuai;
use crate::state::Ime;

/// Simplified Chinese (PRC), the language id the Chinese IMEs register under.
const LANG_ZH_CN: u16 = 0x0804;
/// The US keyboard layout handle.
const HKL_US: isize = 0x0409_0409;
/// The Chinese (PRC) keyboard layout handle that the Chinese IMEs sit under.
const HKL_ZH_CN: isize = 0x0804_0804;

/// `(CLSID, profile GUID)` of the TSF text input processors.
const PINYIN: (GUID, GUID) = (
    GUID::from_u128(0x81D4E9C9_1D3B_41BC_9E6C_4B40BF79E35E),
    GUID::from_u128(0xFA550B04_5AD7_411F_A5AC_CA038EC515D7),
);
const DOUBAO: (GUID, GUID) = (
    GUID::from_u128(0x9D2B2E2B_3C93_4D2F_9D35_6EEB85F0D2B0),
    GUID::from_u128(0x2B4D4B3A_4D4F_4C0A_8E66_7F771A2B9C10),
);

/// Mingkuai. The ids are fixed in the Mingkuai repository (`mingkuai/docs/text-service.md`).
const MINGKUAI: (GUID, GUID) = (
    GUID::from_u128(0x7690FA7F_3909_4316_9F13_EFEE73A2C137),
    GUID::from_u128(0xD7E77583_FDB8_4315_8C70_3BD3024F7582),
);

fn profile_mgr() -> Result<ITfInputProcessorProfileMgr> {
    // SAFETY: plain COM activation of an in-process system class on a COM-initialised thread.
    Ok(unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)? })
}

/// The input methods imetap supports on Windows that the system offers: the US layout when an
/// English (US) layout is in the keyboard layout list, and Microsoft Pinyin and Doubao when their
/// profiles are turned on in the language settings. When the profiles cannot be read, both count
/// as offered.
pub fn available() -> Vec<Ime> {
    init_com();
    let mut found = Vec::new();
    if keyboard_layouts().iter().any(|&hkl| hkl & 0xFFFF == 0x0409) {
        found.push(Ime::Us);
    }
    let tips = enabled_tips();
    for (ime, (clsid, _)) in [(Ime::Pinyin, PINYIN), (Ime::Doubao, DOUBAO)] {
        if tips.as_ref().is_none_or(|tips| tips.contains(&clsid)) {
            found.push(ime);
        }
    }
    found
}

/// The keyboard layout handles in the user's layout list.
fn keyboard_layouts() -> Vec<usize> {
    // SAFETY: the first call only counts. The second fills a buffer of that length.
    unsafe {
        let count = GetKeyboardLayoutList(None);
        let mut list = vec![HKL::default(); count.max(0) as usize];
        let count = GetKeyboardLayoutList(Some(&mut list));
        list.truncate(count.max(0) as usize);
        list.into_iter().map(|hkl| hkl.0 as usize).collect()
    }
}

/// The CLSIDs of the Chinese (PRC) text input processors whose profiles are turned on. `None`
/// when TSF cannot be asked.
fn enabled_tips() -> Option<Vec<GUID>> {
    let mgr = profile_mgr().ok()?;
    // SAFETY: a plain COM call on a COM-initialised thread.
    let profiles = unsafe { mgr.EnumProfiles(LANG_ZH_CN) }.ok()?;
    let mut found = Vec::new();
    loop {
        let mut batch: [TF_INPUTPROCESSORPROFILE; 8] = Default::default();
        let mut fetched = 0u32;
        // SAFETY: `batch` and `fetched` are valid out parameters for the duration of the call.
        if unsafe { profiles.Next(&mut batch, &mut fetched) }.is_err() || fetched == 0 {
            break;
        }
        found.extend(
            batch[..fetched as usize]
                .iter()
                .filter(|p| p.dwFlags & TF_IPP_FLAG_ENABLED != 0)
                .map(|p| p.clsid),
        );
    }
    Some(found)
}

/// Switches the input method. The US layout is requested from the foreground window. The Chinese
/// IMEs are activated for the whole session.
pub fn activate(ime: Ime) -> Result<()> {
    if !ime.is_enabled() {
        bail!("{} is not enabled in config.toml", ime.name());
    }
    let (clsid, profile) = match ime {
        Ime::Us => {
            // ActivateProfile does not change the layout of the foreground window for plain
            // keyboard layouts, so ask the window directly, as `im-select` does.
            request_layout(HKL_US)?;
            return Ok(());
        }
        Ime::Pinyin => PINYIN,
        Ime::Doubao => DOUBAO,
        Ime::Mingkuai if mingkuai::enabled() => MINGKUAI,
        other => bail!("{} is not available on Windows", other.name()),
    };
    // A window that sits on the US layout stays there when only the session profile changes, so
    // that it keeps typing English. Move it to the Chinese layout first.
    if (layout() & 0xFFFF) as u16 != LANG_ZH_CN {
        request_layout(HKL_ZH_CN)?;
    }
    // SAFETY: the GUID pointers outlive the call.
    unsafe {
        profile_mgr()?.ActivateProfile(
            TF_PROFILETYPE_INPUTPROCESSOR,
            LANG_ZH_CN,
            &clsid,
            &profile,
            Default::default(),
            TF_IPPMF_FORSESSION,
        )?;
    }
    Ok(())
}

/// Asks the foreground window to switch to a keyboard layout.
fn request_layout(hkl: isize) -> Result<()> {
    // SAFETY: posting a message to a window handle is always sound.
    unsafe {
        PostMessageW(
            Some(GetForegroundWindow()),
            WM_INPUTLANGCHANGEREQUEST,
            WPARAM(0),
            LPARAM(hkl),
        )?
    };
    Ok(())
}

/// The handle of the foreground window, to notice when it changes.
pub fn foreground() -> isize {
    // SAFETY: querying the foreground window has no preconditions.
    unsafe { GetForegroundWindow().0 as isize }
}

/// The id of the process that owns `window`, 0 when it is gone.
pub fn window_pid(window: isize) -> u32 {
    let mut pid = 0u32;
    // SAFETY: querying the owner of a window handle, into a local. A stale handle gives 0.
    unsafe { GetWindowThreadProcessId(HWND(window as *mut _), Some(&mut pid)) };
    pid
}

/// Whether `window` is still a window.
pub fn is_window(window: isize) -> bool {
    // SAFETY: IsWindow accepts any value and tells whether it is a window handle.
    unsafe { IsWindow(Some(HWND(window as *mut _))).as_bool() }
}

/// Whether the process `pid` still runs. A process that cannot be opened for another reason than
/// not existing counts as running.
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: opens the process for a limited query, reads its exit code into a local and closes
    // the handle.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        };
        let mut code = 0u32;
        let read = GetExitCodeProcess(process, &mut code);
        let _ = CloseHandle(process);
        read.is_err() || code == STILL_ACTIVE.0 as u32
    }
}

/// Whether "Let me use a different input method for each app window" is on in the Windows
/// settings. `None` when it cannot be read.
pub fn per_window_input() -> Option<bool> {
    /// `SPI_GETTHREADLOCALINPUTSETTINGS`.
    const GET_THREAD_LOCAL_INPUT: SYSTEM_PARAMETERS_INFO_ACTION =
        SYSTEM_PARAMETERS_INFO_ACTION(0x104E);
    let mut on = 0i32;
    // SAFETY: the action writes a BOOL into `on`, which outlives the call.
    unsafe {
        SystemParametersInfoW(
            GET_THREAD_LOCAL_INPUT,
            0,
            Some((&mut on as *mut i32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .ok()?;
    Some(on != 0)
}

/// The file name of the program that owns `window`, such as `chrome.exe`. Empty when it cannot be
/// read, for example for an elevated program or a window that is gone.
pub fn window_exe(window: isize) -> String {
    let path = window_exe_path(window);
    path.rsplit('\\').next().unwrap_or_default().to_string()
}

/// The full path of the program that owns `window`. Empty when it cannot be read.
pub fn window_exe_path(window: isize) -> String {
    let mut pid = 0u32;
    // SAFETY: querying the owner of a window handle, into a local. A stale handle gives 0.
    unsafe { GetWindowThreadProcessId(HWND(window as *mut _), Some(&mut pid)) };
    if pid == 0 {
        return String::new();
    }
    // SAFETY: opens the process for a limited query and closes the handle before returning.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let read = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        if read.is_err() {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

/// The keyboard layout handle of the foreground window's thread.
pub fn layout() -> usize {
    // SAFETY: querying the layout of a window's thread has no preconditions.
    unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        GetKeyboardLayout(thread).0 as usize
    }
}

/// Which input method the foreground window is using.
pub fn current() -> Ime {
    let ime = detect();
    if ime.is_enabled() { ime } else { Ime::Other }
}

fn detect() -> Ime {
    let lang = (layout() & 0xFFFF) as u16;
    if lang == 0x0409 {
        return Ime::Us;
    }
    if lang != LANG_ZH_CN {
        return Ime::Other;
    }
    match active_tip() {
        Some(clsid) if clsid == PINYIN.0 => Ime::Pinyin,
        Some(clsid) if clsid == DOUBAO.0 => Ime::Doubao,
        Some(clsid) if clsid == MINGKUAI.0 && mingkuai::enabled() => Ime::Mingkuai,
        _ => Ime::Other,
    }
}

/// CLSID of the active keyboard text input processor of the foreground window.
pub fn active_tip() -> Option<GUID> {
    Some(active_profile()?.clsid)
}

/// The active keyboard profile of the foreground window.
fn active_profile() -> Option<TF_INPUTPROCESSORPROFILE> {
    follow_foreground_layout();
    let mgr = profile_mgr().ok()?;
    let mut profile = TF_INPUTPROCESSORPROFILE::default();
    // SAFETY: `profile` is a valid out parameter for the duration of the call.
    unsafe {
        mgr.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut profile)
            .ok()?
    };
    Some(profile)
}

/// Puts this thread on the keyboard layout of the foreground window. TSF answers `GetActiveProfile`
/// for the calling thread, whose own layout is set at its first input call and does not follow the
/// foreground. A thread that started on another language, as at login when the default input
/// language is English, would read the profile of that language while the foreground uses a
/// Chinese input method. The layout set is the one in effect,
/// so this switches nothing for the user.
fn follow_foreground_layout() {
    let foreground = layout();
    // SAFETY: reads and sets the layout of this thread only. It reaches no window but those of this
    // thread, and none of imetap's windows takes typing.
    unsafe {
        let own = GetKeyboardLayout(0).0 as usize;
        if foreground == 0 || own == foreground {
            return;
        }
        let moved =
            ActivateKeyboardLayout(HKL(foreground as *mut _), ACTIVATE_KEYBOARD_LAYOUT_FLAGS(0));
        debug::log(|| {
            format!(
                "thread layout {own:#x} -> {foreground:#x}: {:?}",
                moved.map(|_| ())
            )
        });
    }
}

/// A name for the active input method, for those imetap does not know: the description a text
/// input processor registers ("Microsoft Pinyin"), or, for a plain keyboard layout, the name of its
/// language in that language ("Deutsch").
pub fn other_name() -> Option<String> {
    let profile = active_profile()?;
    if profile.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR {
        // SAFETY: plain COM activation, and a call whose GUID pointers outlive it.
        let description = unsafe {
            let profiles: ITfInputProcessorProfiles =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)
                    .ok()?;
            profiles
                .GetLanguageProfileDescription(&profile.clsid, profile.langid, &profile.guidProfile)
                .ok()?
        };
        let description = description.to_string();
        if !description.trim().is_empty() {
            return Some(description);
        }
    }
    language_name(profile.langid)
}

/// The name of a language in that language, from its language id.
fn language_name(langid: u16) -> Option<String> {
    let mut locale = [0u16; 85];
    let mut name = [0u16; 128];
    // SAFETY: both buffers are writable for the lengths passed, and `locale` holds a NUL-terminated
    // name when the first call succeeds.
    let len = unsafe {
        if LCIDToLocaleName(langid as u32, Some(&mut locale), 0) == 0 {
            return None;
        }
        GetLocaleInfoEx(
            PCWSTR(locale.as_ptr()),
            LOCALE_SNATIVELANGUAGENAME,
            Some(&mut name),
        )
    };
    (len > 1).then(|| String::from_utf16_lossy(&name[..len as usize - 1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_is_named_in_itself() {
        assert_eq!(language_name(0x0407).as_deref(), Some("Deutsch"));
        assert_eq!(language_name(0x0411).as_deref(), Some("日本語"));
        assert_eq!(language_name(0xFFFF), None);
    }
}

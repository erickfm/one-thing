//! Remembering and restoring Windows' default playback and recording
//! devices. Installing VB-Cable makes Windows switch both to the cable; this
//! puts them back, so her headphones and microphone carry on as before.

use crate::logln;
use std::ffi::c_void;
use windows::core::{Interface, GUID, HRESULT, HSTRING, IUnknown, PCWSTR};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole, IMMDeviceEnumerator,
    MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};

const SLOTS: [(EDataFlow, ERole, &str); 6] = [
    (eRender, eConsole, "output"),
    (eRender, eMultimedia, "output (media)"),
    (eRender, eCommunications, "output (calls)"),
    (eCapture, eConsole, "microphone"),
    (eCapture, eMultimedia, "microphone (media)"),
    (eCapture, eCommunications, "microphone (calls)"),
];

/// The device id in each default slot, in `SLOTS` order.
pub type Defaults = [Option<String>; 6];

fn enumerator() -> Option<IMMDeviceEnumerator> {
    unsafe {
        // Fine if this thread has COM set up already.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()
    }
}

fn id_of(device: &windows::Win32::Media::Audio::IMMDevice) -> Option<String> {
    unsafe {
        let raw = device.GetId().ok()?;
        let id = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const c_void));
        id
    }
}

pub fn current() -> Defaults {
    let mut found: Defaults = Default::default();
    if let Some(enumerator) = enumerator() {
        for (slot, (flow, role, _)) in SLOTS.iter().enumerate() {
            found[slot] =
                unsafe { enumerator.GetDefaultAudioEndpoint(*flow, *role) }.ok().and_then(|d| id_of(&d));
        }
    }
    found
}

/// Ids of the working devices of one kind (playback or recording).
pub fn active(render: bool) -> Vec<String> {
    let mut ids = Vec::new();
    let Some(enumerator) = enumerator() else { return ids };
    unsafe {
        let flow = if render { eRender } else { eCapture };
        let Ok(devices) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { return ids };
        for i in 0..devices.GetCount().unwrap_or(0) {
            if let Some(id) = devices.Item(i).ok().and_then(|d| id_of(&d)) {
                ids.push(id);
            }
        }
    }
    ids
}

/// Make a device the default for one role. Windows has no public call for
/// this; this is the one its own Sound settings use, as other audio tools do.
fn set_default(id: &str, role: ERole) -> windows::core::Result<()> {
    const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
    // Position of SetDefaultEndpoint in the interface, and of Release.
    const SET_DEFAULT_ENDPOINT: usize = 13;
    const RELEASE: usize = 2;
    let id = HSTRING::from(id);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let unknown: IUnknown = CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)?;
        let mut raw: *mut c_void = std::ptr::null_mut();
        unknown.query(&IPOLICY_CONFIG, &mut raw).ok()?;
        let vtable = *(raw as *const *const *const c_void);
        let set: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT =
            std::mem::transmute(*vtable.add(SET_DEFAULT_ENDPOINT));
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtable.add(RELEASE));
        let result = set(raw, PCWSTR(id.as_ptr()), role);
        release(raw);
        result.ok()
    }
}

/// Make a device the default for everything (sound, media and calls).
pub fn make_default(id: &str) {
    for role in [eConsole, eMultimedia, eCommunications] {
        if let Err(e) = set_default(id, role) {
            logln!("could not change the default device: {e}");
        }
    }
}

/// Put every default slot back to what it was in `before`, where it changed.
/// Slots that had no device before are left alone.
pub fn restore(before: &Defaults) {
    let now = current();
    for (slot, (_, role, what)) in SLOTS.iter().enumerate() {
        let Some(wanted) = &before[slot] else { continue };
        if now[slot].as_ref() == Some(wanted) {
            continue;
        }
        match set_default(wanted, *role) {
            Ok(()) => logln!("put the default {what} back to what it was"),
            Err(e) => logln!("could not put the default {what} back: {e}"),
        }
    }
}

/// For the self-test: switch the default playback device to another one and
/// back, and say whether Windows followed.
pub fn switch_test() -> Result<String, String> {
    let before = current();
    let original = before[0].clone().ok_or("no default playback device")?;
    let other = active(true).into_iter().find(|id| *id != original).ok_or("only one playback device")?;
    let mut wanted = before.clone();
    for slot in 0..3 {
        wanted[slot] = Some(other.clone());
    }
    restore(&wanted);
    let switched = current();
    restore(&before);
    let back = current();
    if switched[..3].iter().all(|id| id.as_ref() == Some(&other)) && back == before {
        Ok("switched the default playback device to another device and back".to_string())
    } else {
        Err(format!("asked for {other}, got {:?}; afterwards {:?}, expected {:?}", &switched[..3], &back[..3], &before[..3]))
    }
}

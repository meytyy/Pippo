//! OS permission checks: microphone (macOS + Windows) and Accessibility (macOS,
//! required to synthesise Cmd+V).

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Granted,
    Denied,
    NotDetermined,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    pub microphone: Status,
    pub accessibility: Status,
    /// Whether this platform has an Accessibility permission at all.
    pub needs_accessibility: bool,
}

pub fn check() -> Permissions {
    Permissions {
        microphone: platform::microphone(),
        accessibility: platform::accessibility(),
        needs_accessibility: cfg!(target_os = "macos"),
    }
}

pub use platform::{open_settings, prompt_accessibility, request_microphone};

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;

    use block2::RcBlock;
    use objc2::{msg_send, rc::Retained, runtime::{AnyClass, AnyObject, Bool}};
    use objc2_foundation::NSString;

    use super::Status;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    }

    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {}

    const AV_MEDIA_TYPE_AUDIO: &str = "soun";

    pub fn accessibility() -> Status {
        // SAFETY: no arguments, pure query.
        if unsafe { AXIsProcessTrusted() } {
            Status::Granted
        } else {
            Status::Denied
        }
    }

    /// Shows the system "allow accessibility" prompt and adds Pippo to the list.
    pub fn prompt_accessibility() {
        // SAFETY: building an NSDictionary with Foundation class methods; CFDictionary is
        // toll-free bridged so the pointer is a valid `CFDictionaryRef`.
        unsafe {
            let key = NSString::from_str("AXTrustedCheckOptionPrompt");
            let yes: Retained<AnyObject> = msg_send![objc2::class!(NSNumber), numberWithBool: true];
            let dict: Retained<AnyObject> =
                msg_send![objc2::class!(NSDictionary), dictionaryWithObject: &*yes, forKey: &*key];
            let _ = AXIsProcessTrustedWithOptions(Retained::as_ptr(&dict).cast());
        }
    }

    fn capture_device() -> Option<&'static AnyClass> {
        AnyClass::get(c"AVCaptureDevice")
    }

    pub fn microphone() -> Status {
        let Some(cls) = capture_device() else {
            return Status::NotDetermined;
        };
        let media = NSString::from_str(AV_MEDIA_TYPE_AUDIO);
        // SAFETY: +[AVCaptureDevice authorizationStatusForMediaType:] returns NSInteger.
        let status: isize = unsafe { msg_send![cls, authorizationStatusForMediaType: &*media] };
        match status {
            3 => Status::Granted,
            0 => Status::NotDetermined,
            _ => Status::Denied, // 1 restricted, 2 denied
        }
    }

    pub fn request_microphone() {
        let Some(cls) = capture_device() else { return };
        let media = NSString::from_str(AV_MEDIA_TYPE_AUDIO);
        let block = RcBlock::new(|granted: Bool| {
            tracing::info!("microphone permission granted: {}", granted.as_bool());
        });
        // SAFETY: documented AVFoundation API; the block is copied by the callee.
        unsafe {
            let _: () = msg_send![cls, requestAccessForMediaType: &*media, completionHandler: &*block];
        }
    }

    pub fn open_settings(kind: &str) {
        let pane = match kind {
            "microphone" => "Privacy_Microphone",
            _ => "Privacy_Accessibility",
        };
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        if let Err(e) = std::process::Command::new("open").arg(url).spawn() {
            tracing::warn!("open settings: {e}");
        }
    }
}

#[cfg(windows)]
mod platform {
    use windows::{
        core::{w, PCWSTR},
        Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ},
    };

    use super::Status;

    const STORE: PCWSTR =
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone");
    const STORE_NON_PACKAGED: PCWSTR = w!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone\\NonPackaged"
    );

    fn read(root: HKEY, key: PCWSTR) -> Option<String> {
        let mut buf = [0u16; 32];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: buffer and length describe valid writable memory.
        let rc = unsafe {
            RegGetValueW(
                root,
                key,
                w!("Value"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut len),
            )
        };
        if rc.is_err() {
            return None;
        }
        let chars = (len as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..chars.min(buf.len())]))
    }

    /// Windows privacy switches: device-wide (HKLM), "let apps access" (HKCU) and
    /// "let desktop apps access" (HKCU\NonPackaged). Any "Deny" blocks us.
    pub fn microphone() -> Status {
        let values = [
            read(HKEY_LOCAL_MACHINE, STORE),
            read(HKEY_CURRENT_USER, STORE),
            read(HKEY_CURRENT_USER, STORE_NON_PACKAGED),
        ];
        if values.iter().flatten().any(|v| v.eq_ignore_ascii_case("deny")) {
            Status::Denied
        } else {
            Status::Granted
        }
    }

    pub fn accessibility() -> Status {
        Status::Granted
    }

    pub fn prompt_accessibility() {}

    pub fn request_microphone() {
        open_settings("microphone");
    }

    pub fn open_settings(kind: &str) {
        let uri = match kind {
            "microphone" => "ms-settings:privacy-microphone",
            _ => "ms-settings:privacy",
        };
        if let Err(e) = std::process::Command::new("explorer").arg(uri).spawn() {
            tracing::warn!("open settings: {e}");
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::Status;
    pub fn microphone() -> Status {
        Status::Granted
    }
    pub fn accessibility() -> Status {
        Status::Granted
    }
    pub fn prompt_accessibility() {}
    pub fn request_microphone() {}
    pub fn open_settings(_: &str) {}
}

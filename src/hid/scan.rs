//! Enumeration of SteelSeries HID collections.

use std::ffi::CStr;

use hidapi::HidApi;

use super::{InterfaceInfo, ReportSizes};
use crate::protocol::STEELSERIES_VID;

/// Lists every collection of every connected SteelSeries device. Call
/// [`HidApi::refresh_devices`] or [`HidApi::add_devices`] first.
pub fn list_interfaces(api: &HidApi) -> Vec<InterfaceInfo> {
    let mut interfaces: Vec<_> = api
        .device_list()
        .filter(|device| device.vendor_id() == STEELSERIES_VID)
        .map(|device| InterfaceInfo {
            path: device.path().to_owned(),
            vid: device.vendor_id(),
            pid: device.product_id(),
            product: device.product_string().unwrap_or("unknown").to_owned(),
            interface_number: device.interface_number(),
            usage_page: device.usage_page(),
            usage: device.usage(),
            sizes: report_sizes(device.path()),
            is_mock: false,
        })
        .collect();
    interfaces.sort_by(|a, b| {
        (a.pid, a.interface_number, &a.path).cmp(&(b.pid, b.interface_number, &b.path))
    });
    interfaces
}

/// Picks the collection to open automatically: the command collection of a supported model.
pub fn auto_connect_candidate(interfaces: &[InterfaceInfo]) -> Option<&InterfaceInfo> {
    interfaces
        .iter()
        .filter(|interface| interface.is_supported())
        // Prefer the documented usage over other vendor collections on the same interface.
        .max_by_key(|interface| interface.is_command_collection())
}

/// Reads the report lengths from the driver.
///
/// The handle is opened without read or write access, which also works for keyboard and mouse
/// collections that Windows holds exclusively.
#[cfg(windows)]
fn report_sizes(path: &CStr) -> Option<ReportSizes> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Devices::HumanInterfaceDevice::{
        HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData, HidD_GetPreparsedData, HidP_GetCaps,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let wide: Vec<u16> = path.to_str().ok()?.encode_utf16().chain([0]).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call. The handle and the preparsed data
    // are released on every path below and not used afterwards.
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut sizes = None;
        let mut preparsed = Default::default();
        if HidD_GetPreparsedData(handle, &mut preparsed) {
            let mut caps: HIDP_CAPS = std::mem::zeroed();
            if HidP_GetCaps(preparsed, &mut caps) == HIDP_STATUS_SUCCESS {
                sizes = Some(ReportSizes {
                    input: caps.InputReportByteLength,
                    output: caps.OutputReportByteLength,
                    feature: caps.FeatureReportByteLength,
                });
            }
            HidD_FreePreparsedData(preparsed);
        }
        CloseHandle(handle);
        sizes
    }
}

#[cfg(not(windows))]
fn report_sizes(_path: &CStr) -> Option<ReportSizes> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interface(pid: u16, interface_number: i32, usage_page: u16) -> InterfaceInfo {
        InterfaceInfo {
            path: c"test".to_owned(),
            vid: STEELSERIES_VID,
            pid,
            product: String::new(),
            interface_number,
            usage_page,
            usage: 1,
            sizes: None,
            is_mock: false,
        }
    }

    #[test]
    fn only_the_command_collection_is_opened_automatically() {
        let interfaces = [
            interface(0x1610, 0, 0x0001),
            interface(0x1610, 1, 0xFFC0),
            interface(0x1610, 4, 0xFFC1),
        ];
        assert_eq!(auto_connect_candidate(&interfaces), Some(&interfaces[1]));
        // Known vendor, but no protocol implementation: never touched automatically.
        assert_eq!(
            auto_connect_candidate(&[interface(0x1630, 1, 0xFFC0)]),
            None
        );
    }
}

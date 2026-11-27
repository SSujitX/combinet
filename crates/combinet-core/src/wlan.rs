//! Wi-Fi network names (SSIDs) and signal strength from the Windows WLAN API.

use std::collections::HashMap;

/// What a Wi-Fi adapter is connected to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiInfo {
    pub ssid: String,
    /// 0..=100
    pub signal: u8,
}

/// Connected Wi-Fi adapters, keyed by adapter GUID in `{UPPERCASE}` form
/// (the same as the adapter name on Windows).
#[cfg(windows)]
pub fn connected() -> HashMap<String, WifiInfo> {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::NetworkManagement::WiFi::{
        WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WlanCloseHandle,
        WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
        wlan_interface_state_connected, wlan_intf_opcode_current_connection,
    };

    let mut out = HashMap::new();
    unsafe {
        let mut version = 0u32;
        let mut handle: HANDLE = null_mut();
        if WlanOpenHandle(2, null(), &mut version, &mut handle) != 0 {
            return out; // WLAN service not running (no Wi-Fi hardware)
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(handle, null(), &mut list) == 0 && !list.is_null() {
            let count = (*list).dwNumberOfItems as usize;
            let first = (*list).InterfaceInfo.as_ptr();
            for i in 0..count {
                let info: &WLAN_INTERFACE_INFO = &*first.add(i);
                if info.isState != wlan_interface_state_connected {
                    continue;
                }
                let mut size = 0u32;
                let mut data: *mut c_void = null_mut();
                let rc = WlanQueryInterface(
                    handle,
                    &info.InterfaceGuid,
                    wlan_intf_opcode_current_connection,
                    null(),
                    &mut size,
                    &mut data,
                    null_mut(),
                );
                if rc != 0 || data.is_null() {
                    continue;
                }
                let attrs = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                let assoc = &attrs.wlanAssociationAttributes;
                let len = (assoc.dot11Ssid.uSSIDLength as usize).min(32);
                let ssid = String::from_utf8_lossy(&assoc.dot11Ssid.ucSSID[..len]).into_owned();
                let signal = assoc.wlanSignalQuality.min(100) as u8;
                WlanFreeMemory(data);
                let g = info.InterfaceGuid;
                let key = format!(
                    "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
                    g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3],
                    g.data4[4], g.data4[5], g.data4[6], g.data4[7]
                );
                if !ssid.is_empty() {
                    out.insert(key, WifiInfo { ssid, signal });
                }
            }
            WlanFreeMemory(list as *const c_void);
        }
        WlanCloseHandle(handle, null());
    }
    out
}

#[cfg(not(windows))]
pub fn connected() -> HashMap<String, WifiInfo> {
    HashMap::new()
}

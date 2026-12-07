//! Wi-Fi in media streaming mode while a session runs, as Moonlight does: the adapter skips the
//! background scans that freeze many cards for 50–100 ms every minute or two, which shows as a
//! stall or a burst of lost packets in the stream. Windows keeps the mode while the WLAN handle
//! stays open, so the session holds this and dropping it closes the handle.

/// Holds the WLAN handle with media streaming mode on. Nothing on systems without Wi-Fi.
pub(super) struct WifiStreaming {
    #[cfg(windows)]
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "held for its Drop, which closes the handle")
    )]
    session: Option<windows::Session>,
}

impl WifiStreaming {
    pub(super) fn start() -> Self {
        #[cfg(windows)]
        {
            let session = windows::Session::open();
            if let Some(session) = &session
                && session.adapters > 0
            {
                eprintln!(
                    "Wi-Fi media streaming mode on {} adapter(s)",
                    session.adapters
                );
            }
            Self { session }
        }
        #[cfg(not(windows))]
        Self {}
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use windows_sys::{
        Win32::{
            Foundation::{FreeLibrary, HANDLE, HMODULE},
            NetworkManagement::WiFi::{
                WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WLAN_INTF_OPCODE,
                wlan_interface_state_connected, wlan_intf_opcode_media_streaming_mode,
            },
            System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        },
        core::GUID,
    };

    type Open = unsafe extern "system" fn(u32, *const c_void, *mut u32, *mut HANDLE) -> u32;
    type Close = unsafe extern "system" fn(HANDLE, *const c_void) -> u32;
    type Enumerate =
        unsafe extern "system" fn(HANDLE, *const c_void, *mut *mut WLAN_INTERFACE_INFO_LIST) -> u32;
    type Free = unsafe extern "system" fn(*const c_void);
    type Set = unsafe extern "system" fn(
        HANDLE,
        *const GUID,
        WLAN_INTF_OPCODE,
        u32,
        *const c_void,
        *const c_void,
    ) -> u32;
    #[cfg(test)]
    type Query = unsafe extern "system" fn(
        HANDLE,
        *const GUID,
        WLAN_INTF_OPCODE,
        *const c_void,
        *mut u32,
        *mut *mut c_void,
        *mut windows_sys::Win32::NetworkManagement::WiFi::WLAN_OPCODE_VALUE_TYPE,
    ) -> u32;

    /// wlanapi.dll, loaded at run time: an import would stop the player from starting on a
    /// Windows without the WLAN service's library (Server, some embedded editions).
    struct Api {
        library: HMODULE,
        open: Open,
        close: Close,
        enumerate: Enumerate,
        free: Free,
        set: Set,
        #[cfg(test)]
        query: Query,
    }

    /// An export found by name, as the function type it is documented to have.
    ///
    /// # Safety
    /// `T` must be the export's real signature, an `extern "system"` function pointer.
    unsafe fn export<T>(found: unsafe extern "system" fn() -> isize) -> T {
        assert_eq!(size_of::<T>(), size_of::<usize>());
        // SAFETY: Function pointers of any signature have the same size; the caller names it.
        unsafe { std::mem::transmute_copy(&found) }
    }

    impl Api {
        fn load() -> Option<Self> {
            let name: Vec<u16> = "wlanapi.dll\0".encode_utf16().collect();
            // SAFETY: A nul-terminated name; the search is limited to System32.
            let library = unsafe {
                LoadLibraryExW(
                    name.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            };
            if library.is_null() {
                return None;
            }
            // SAFETY: Each name is a WLAN API export with the signature of its type above.
            let api = unsafe {
                let find = |symbol: &[u8]| GetProcAddress(library, symbol.as_ptr());
                (|| {
                    Some(Self {
                        library,
                        open: export::<Open>(find(b"WlanOpenHandle\0")?),
                        close: export::<Close>(find(b"WlanCloseHandle\0")?),
                        enumerate: export::<Enumerate>(find(b"WlanEnumInterfaces\0")?),
                        free: export::<Free>(find(b"WlanFreeMemory\0")?),
                        set: export::<Set>(find(b"WlanSetInterface\0")?),
                        #[cfg(test)]
                        query: export::<Query>(find(b"WlanQueryInterface\0")?),
                    })
                })()
            };
            if api.is_none() {
                // SAFETY: Loaded above and not used after this.
                unsafe { FreeLibrary(library) };
            }
            api
        }
    }

    /// windows-sys GUIDs do not compare.
    fn same(left: &GUID, right: &GUID) -> bool {
        (left.data1, left.data2, left.data3, left.data4)
            == (right.data1, right.data2, right.data3, right.data4)
    }

    pub(super) struct Session {
        api: Api,
        handle: HANDLE,
        pub(super) adapters: usize,
        connected: Vec<GUID>,
    }

    impl Session {
        pub(super) fn open() -> Option<Self> {
            let api = Api::load()?;
            let mut version = 0;
            let mut handle = std::ptr::null_mut();
            // SAFETY: Version 2 is the Vista+ API; the out pointers are valid.
            if unsafe { (api.open)(2, std::ptr::null(), &mut version, &mut handle) } != 0 {
                // No WLAN service (a PC without Wi-Fi): nothing to do.
                // SAFETY: Nothing from the library is in use.
                unsafe { FreeLibrary(api.library) };
                return None;
            }
            let mut session = Self {
                api,
                handle,
                adapters: 0,
                connected: Vec::new(),
            };
            session.enable();
            Some(session)
        }

        fn interfaces(&self) -> Vec<WLAN_INTERFACE_INFO> {
            let mut list = std::ptr::null_mut();
            // SAFETY: The handle is open; the list is freed with WlanFreeMemory below.
            if unsafe { (self.api.enumerate)(self.handle, std::ptr::null(), &mut list) } != 0
                || list.is_null()
            {
                return Vec::new();
            }
            // SAFETY: The list holds dwNumberOfItems entries from InterfaceInfo on.
            let interfaces = unsafe {
                let count = (*list).dwNumberOfItems as usize;
                std::slice::from_raw_parts(
                    (&raw const (*list).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>(),
                    count,
                )
                .to_vec()
            };
            // SAFETY: Allocated by WlanEnumInterfaces.
            unsafe { (self.api.free)(list.cast()) };
            interfaces
        }

        /// Connected adapters only: the one the stream uses is among them.
        fn enable(&mut self) {
            self.enable_where(|state| state == wlan_interface_state_connected);
        }

        pub(super) fn enable_where(&mut self, wanted: impl Fn(i32) -> bool) {
            let on: i32 = 1;
            for interface in self.interfaces() {
                if !wanted(interface.isState)
                    || self
                        .connected
                        .iter()
                        .any(|guid| same(guid, &interface.InterfaceGuid))
                {
                    continue;
                }
                // SAFETY: A GUID from the enumeration and a BOOL, as the opcode takes.
                let status = unsafe {
                    (self.api.set)(
                        self.handle,
                        &interface.InterfaceGuid,
                        wlan_intf_opcode_media_streaming_mode,
                        size_of::<i32>() as u32,
                        (&raw const on).cast(),
                        std::ptr::null(),
                    )
                };
                if status == 0 {
                    self.adapters += 1;
                    self.connected.push(interface.InterfaceGuid);
                } else {
                    eprintln!("Wi-Fi media streaming mode refused ({status})");
                }
            }
        }

        /// What Windows reports for the adapters this session switched.
        #[cfg(test)]
        pub(super) fn streaming(&self) -> Vec<bool> {
            self.connected
                .iter()
                .map(|guid| {
                    let (mut size, mut data, mut kind) = (0, std::ptr::null_mut(), 0);
                    // SAFETY: The handle is open; the value is freed with WlanFreeMemory.
                    let status = unsafe {
                        (self.api.query)(
                            self.handle,
                            guid,
                            wlan_intf_opcode_media_streaming_mode,
                            std::ptr::null(),
                            &mut size,
                            &mut data,
                            &mut kind,
                        )
                    };
                    if status != 0 || data.is_null() {
                        return false;
                    }
                    // SAFETY: The opcode's value is a BOOL.
                    let on = unsafe { *data.cast::<i32>() } != 0;
                    // SAFETY: Allocated by WlanQueryInterface.
                    unsafe { (self.api.free)(data) };
                    on
                })
                .collect()
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: Opened in `open`; closing ends media streaming mode for this client.
            unsafe {
                (self.api.close)(self.handle, std::ptr::null());
                FreeLibrary(self.api.library);
            }
        }
    }
}

// Elsewhere the session holds nothing.
#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn wifi_streaming_mode_holds_while_the_session_does() {
        let mut wifi = WifiStreaming::start();
        // A PC without Wi-Fi has no session and switches nothing.
        if let Some(session) = &mut wifi.session {
            // A PC on a cable has its Wi-Fi disconnected: switch it anyway to exercise the API.
            session.enable_where(|_| true);
            // Every adapter it switched reports the mode on while the handle is open.
            let streaming = session.streaming();
            eprintln!("Wi-Fi adapters in media streaming mode: {streaming:?}");
            assert!(streaming.iter().all(|&on| on));
        }
    }
}

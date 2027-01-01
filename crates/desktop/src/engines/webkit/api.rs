//! WebKit's C API, as much of it as the helper uses, loaded from `WebKit2.dll` when it
//! starts. Names and signatures are those of WebKit's headers (`UIProcess/API/C`).
use std::{
    ffi::{c_void, CString},
    os::windows::ffi::OsStrExt,
    path::Path,
    sync::OnceLock,
};

use windows::{
    core::{PCSTR, PCWSTR},
    Win32::{
        Foundation::{HWND, RECT},
        System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH},
    },
};

/// One of WebKit's objects.
pub(super) type Ref = *const c_void;

macro_rules! functions {
    ($($name:ident($($arg:ty),*) $(-> $out:ty)?;)*) => {
        #[allow(non_snake_case)]
        pub(super) struct Api { $(pub(super) $name: unsafe extern "C" fn($($arg),*) $(-> $out)?,)* }

        impl Api {
            unsafe fn from(library: windows::Win32::Foundation::HMODULE) -> Result<Api, &'static str> {
                Ok(Api { $($name: {
                    let name = concat!(stringify!($name), "\0");
                    let at = GetProcAddress(library, PCSTR(name.as_ptr())).ok_or(stringify!($name))?;
                    std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        unsafe extern "C" fn($($arg),*) $(-> $out)?,
                    >(at)
                },)* })
            }
        }
    };
}

functions! {
    // Objects, text and addresses.
    WKRetain(Ref) -> Ref;
    WKRelease(Ref);
    WKGetTypeID(Ref) -> u32;
    WKStringGetTypeID() -> u32;
    WKStringCreateWithUTF8CStringWithLength(*const u8, usize) -> Ref;
    WKStringGetMaximumUTF8CStringSize(Ref) -> usize;
    WKStringGetUTF8CString(Ref, *mut u8, usize) -> usize;
    WKURLCreateWithUTF8CString(*const i8) -> Ref;
    WKURLCopyString(Ref) -> Ref;
    WKArrayCreate(*const Ref, usize) -> Ref;
    WKErrorGetErrorCode(Ref) -> i32;
    WKErrorCopyDomain(Ref) -> Ref;
    WKErrorCopyFailingURL(Ref) -> Ref;
    WKErrorCopyLocalizedDescription(Ref) -> Ref;
    // Where sites' data goes, and the processes.
    WKWebsiteDataStoreConfigurationCreate() -> Ref;
    WKWebsiteDataStoreConfigurationSetNetworkCacheDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetIndexedDBDatabaseDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetLocalStorageDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetCacheStorageDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetGeneralStorageDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetServiceWorkerRegistrationDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetResourceLoadStatisticsDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetCookieStorageFile(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetMediaKeysStorageDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetWebSQLDatabaseDirectory(Ref, Ref);
    WKWebsiteDataStoreCreateWithConfiguration(Ref) -> Ref;
    WKContextConfigurationCreate() -> Ref;
    WKContextConfigurationSetInjectedBundlePath(Ref, Ref);
    WKContextConfigurationSetPrewarmsProcessesAutomatically(Ref, bool);
    WKContextConfigurationSetUsesWebProcessCache(Ref, bool);
    WKContextCreateWithConfiguration(Ref) -> Ref;
    WKContextSetCacheModel(Ref, u32);
    WKContextSetInjectedBundleClient(Ref, *const Ref);
    WKPreferencesCreate() -> Ref;
    WKPreferencesSetFullScreenEnabled(Ref, bool);
    WKPreferencesSetJavaScriptCanOpenWindowsAutomatically(Ref, bool);
    WKUserContentControllerCreate() -> Ref;
    WKPageConfigurationCreate() -> Ref;
    WKPageConfigurationSetWebsiteDataStore(Ref, Ref);
    WKPageConfigurationSetContext(Ref, Ref);
    WKPageConfigurationSetPreferences(Ref, Ref);
    WKPageConfigurationSetUserContentController(Ref, Ref);
    // Pages and their windows.
    WKViewCreate(*const RECT, Ref, HWND) -> Ref;
    WKViewGetPage(Ref) -> Ref;
    WKViewGetWindow(Ref) -> HWND;
    WKViewSetIsInWindow(Ref, bool);
    WKViewWindowAncestryDidChange(Ref);
    WKPageClose(Ref);
    WKPageLoadURL(Ref, Ref);
    WKPageLoadAlternateHTMLString(Ref, Ref, Ref, Ref);
    WKPageReload(Ref);
    WKPageGoBack(Ref);
    WKPageGoForward(Ref);
    WKPageCanGoBack(Ref) -> bool;
    WKPageCanGoForward(Ref) -> bool;
    WKPageCopyActiveURL(Ref) -> Ref;
    WKPageSetPageZoomFactor(Ref, f64);
    WKPageSetApplicationNameForUserAgent(Ref, Ref);
    WKPagePostMessageToInjectedBundle(Ref, Ref, Ref);
    WKPageSetPageInjectedBundleClient(Ref, *const Ref);
    WKPageSetPageNavigationClient(Ref, *const Ref);
    WKPageSetPageStateClient(Ref, *const Ref);
    WKPageSetPageUIClient(Ref, *const Ref);
    // What pages ask about.
    WKNavigationActionCopyRequest(Ref) -> Ref;
    WKNavigationActionShouldPerformDownload(Ref) -> bool;
    WKURLRequestCopyURL(Ref) -> Ref;
    WKNavigationResponseCanShowMIMEType(Ref) -> bool;
    WKNavigationResponseCopyResponse(Ref) -> Ref;
    WKURLResponseIsAttachment(Ref) -> bool;
    WKFramePolicyListenerUse(Ref);
    WKFramePolicyListenerIgnore(Ref);
    WKDownloadCancel(Ref, Ref, Ref);
    WKPageRunJavaScriptAlertResultListenerCall(Ref);
    WKPageRunJavaScriptConfirmResultListenerCall(Ref, bool);
    WKPageRunJavaScriptPromptResultListenerCall(Ref, Ref);
    WKOpenPanelParametersGetAllowsMultipleFiles(Ref) -> bool;
    WKOpenPanelParametersGetAllowsDirectories(Ref) -> bool;
    WKOpenPanelResultListenerChooseFiles(Ref, Ref, Ref);
    WKOpenPanelResultListenerCancel(Ref);
    WKAuthenticationChallengeGetProtectionSpace(Ref) -> Ref;
    WKAuthenticationChallengeGetDecisionListener(Ref) -> Ref;
    WKAuthenticationDecisionListenerUseCredential(Ref, Ref);
    WKAuthenticationDecisionListenerCancel(Ref);
    WKProtectionSpaceCopyHost(Ref) -> Ref;
    WKProtectionSpaceGetAuthenticationScheme(Ref) -> u32;
    WKCredentialCreate(Ref, Ref, u32) -> Ref;
}

static API: OnceLock<Api> = OnceLock::new();

/// WebKit's functions. Only after [`load`].
pub(super) fn api() -> &'static Api {
    API.get().expect("WebKit is loaded first")
}

/// Load the engine.
pub(super) fn load(dll: &Path) -> anyhow::Result<()> {
    let path: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
    let api = unsafe {
        // Its other libraries are beside it.
        let flags = LOAD_WITH_ALTERED_SEARCH_PATH;
        let library = LoadLibraryExW(PCWSTR(path.as_ptr()), None, flags)?;
        Api::from(library).map_err(|name| anyhow::anyhow!("this WebKit has no {name}"))?
    };
    let _ = API.set(api);
    Ok(())
}

/// An object that's ours to release: what WebKit's `Create` and `Copy` functions return.
pub(super) struct Owned(Ref);

impl Owned {
    /// Take over a reference.
    pub(super) fn new(object: Ref) -> Owned {
        Owned(object)
    }

    /// Hold on to an object that WebKit only lent.
    pub(super) fn keep(object: Ref) -> Owned {
        if !object.is_null() {
            unsafe { (api().WKRetain)(object) };
        }
        Owned(object)
    }

    pub(super) fn get(&self) -> Ref {
        self.0
    }

    /// Give the reference away.
    pub(super) fn into_raw(self) -> Ref {
        std::mem::ManuallyDrop::new(self).0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { (api().WKRelease)(self.0) };
        }
    }
}

/// `text` as one of WebKit's strings.
pub(super) fn string(text: &str) -> Owned {
    let create = api().WKStringCreateWithUTF8CStringWithLength;
    Owned(unsafe { create(text.as_ptr(), text.len()) })
}

/// One of WebKit's strings as text; empty if it isn't one.
pub(super) fn text(string: Ref) -> String {
    let api = api();
    unsafe {
        if string.is_null() || (api.WKGetTypeID)(string) != (api.WKStringGetTypeID)() {
            return String::new();
        }
        let mut bytes = vec![0u8; (api.WKStringGetMaximumUTF8CStringSize)(string)];
        // Counts the zero at the end.
        let wrote = (api.WKStringGetUTF8CString)(string, bytes.as_mut_ptr(), bytes.len());
        bytes.truncate(wrote.saturating_sub(1));
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// An address as one of WebKit's.
pub(super) fn url(address: &str) -> Option<Owned> {
    let address = CString::new(address).ok()?;
    let url = Owned(unsafe { (api().WKURLCreateWithUTF8CString)(address.as_ptr()) });
    (!url.0.is_null()).then_some(url)
}

/// One of WebKit's addresses as text; empty if there is none. Takes over the reference.
pub(super) fn address(url: Ref) -> String {
    let url = Owned(url);
    if url.0.is_null() {
        return String::new();
    }
    text(Owned(unsafe { (api().WKURLCopyString)(url.0) }).0)
}

/// One of WebKit's tables of callbacks: its version, `info` (which every callback gets
/// back last) and `size` callbacks, those given at their places.
pub(super) fn table(version: i32, size: usize, info: u64, callbacks: &[(usize, Ref)]) -> Vec<Ref> {
    let mut table = vec![std::ptr::null(); 2 + size];
    table[0] = version as usize as Ref;
    table[1] = info as usize as Ref;
    for (at, callback) in callbacks {
        table[2 + at] = *callback;
    }
    table
}

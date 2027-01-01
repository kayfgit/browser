//! The part of the WebKit engine that runs in the page processes: a library WebKit loads
//! into each of them (its "injected bundle").
//!
//! WebKit's C API only adds scripts to the world a page's own scripts live in, where the
//! page could see and change the shell's. A bundle can make a world of its own, so this
//! one runs the shell's scripts there, gives them `window.__post`, and runs what the
//! browser asks for.
//!
//! `build.rs` compiles this file on its own, so it uses nothing but the standard library.
//! [`super::host`] unpacks it beside the engine and speaks to it with the messages below.
use std::{
    ffi::{c_char, c_void, CString},
    ptr::null,
    sync::{Mutex, OnceLock},
};

type Ref = *const c_void;

/// To the helper, answered at once: the scripts for the page in the body.
const INIT: &str = "init";
/// To the helper: a script called `window.__post`.
const POST: &str = "post";
/// To the helper: `<id>\n<1 if it worked>\n<the result or the error>`.
const ANSWER: &str = "answer";
/// From the helper: run this.
const EVAL: &str = "eval";
/// From the helper: `<id>\n<script>`, run it and answer.
const QUERY: &str = "query";

/// The longest text worth passing on: the browser drops longer messages.
const MAX_TEXT: usize = 4 * 1024 * 1024;

// Positions in WebKit's tables of callbacks, after the version and our own pointer.
const DID_CREATE_PAGE: usize = 0;
const WILL_DESTROY_PAGE: usize = 1;
const DID_RECEIVE_MESSAGE_TO_PAGE: usize = 4;
const DID_CLEAR_WINDOW_OBJECT: usize = 14;

const AT_DOCUMENT_START: u32 = 0;
const TOP_FRAME_ONLY: u32 = 1;
/// Scripts can't replace or delete it, or find it by listing.
const FIXED: u32 = (1 << 1) | (1 << 2) | (1 << 3);

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleA(name: *const c_char) -> Ref;
    fn GetProcAddress(module: Ref, name: *const c_char) -> Ref;
}

/// The functions used here, from the two libraries the page process has loaded already.
macro_rules! functions {
    ($($library:literal { $($name:ident($($arg:ty),*) $(-> $out:ty)?;)* })*) => {
        #[allow(non_snake_case)]
        struct Functions { $($($name: unsafe extern "C" fn($($arg),*) $(-> $out)?,)*)* }

        impl Functions {
            fn load() -> Option<Functions> {
                Some(unsafe { Functions { $($($name: {
                    let library = GetModuleHandleA(concat!($library, "\0").as_ptr().cast());
                    let at = GetProcAddress(library, concat!(stringify!($name), "\0").as_ptr().cast());
                    if at.is_null() {
                        return None;
                    }
                    std::mem::transmute::<Ref, unsafe extern "C" fn($($arg),*) $(-> $out)?>(at)
                },)*)* } })
            }
        }
    };
}

functions! {
    "WebKit2.dll" {
        WKRelease(Ref);
        WKGetTypeID(Ref) -> u32;
        WKStringGetTypeID() -> u32;
        WKStringCreateWithUTF8CStringWithLength(*const u8, usize) -> Ref;
        WKStringGetMaximumUTF8CStringSize(Ref) -> usize;
        WKStringGetUTF8CString(Ref, *mut u8, usize) -> usize;
        WKBundleSetClient(Ref, *const Ref);
        WKBundlePostSynchronousMessage(Ref, Ref, Ref, *mut Ref);
        WKBundleScriptWorldCreateWorld() -> Ref;
        WKBundlePageSetPageLoaderClient(Ref, *const Ref);
        WKBundlePageAddUserScriptInWorld(Ref, Ref, Ref, u32, u32);
        WKBundlePageGetMainFrame(Ref) -> Ref;
        WKBundlePagePostMessage(Ref, Ref, Ref);
        WKBundleFrameIsMainFrame(Ref) -> bool;
        WKBundleFrameGetJavaScriptContextForWorld(Ref, Ref) -> Ref;
    }
    "JavaScriptCore.dll" {
        JSStringCreateWithUTF8CString(*const c_char) -> Ref;
        JSStringRelease(Ref);
        JSStringGetLength(Ref) -> usize;
        JSStringGetMaximumUTF8CStringSize(Ref) -> usize;
        JSStringGetUTF8CString(Ref, *mut u8, usize) -> usize;
        JSValueToStringCopy(Ref, Ref, *mut Ref) -> Ref;
        JSValueMakeUndefined(Ref) -> Ref;
        JSContextGetGlobalObject(Ref) -> Ref;
        JSObjectMakeFunctionWithCallback(Ref, Ref, Post) -> Ref;
        JSObjectSetProperty(Ref, Ref, Ref, Ref, u32, *mut Ref);
        JSEvaluateScript(Ref, Ref, Ref, Ref, i32, *mut Ref) -> Ref;
    }
}

/// A function scripts can call: context, function, `this`, argument count, arguments, error.
type Post = unsafe extern "C" fn(Ref, Ref, Ref, usize, *const Ref, *mut Ref) -> Ref;

/// This process's side of the bundle.
struct Bundle {
    call: Functions,
    bundle: usize,
    world: usize,
    /// The pages alive here, by address: the one a script belongs to is found by its
    /// document's context.
    pages: Mutex<Vec<usize>>,
}

static BUNDLE: OnceLock<Bundle> = OnceLock::new();

/// WebKit calls this once it has loaded the library.
///
/// # Safety
/// Only for WebKit to call, with its own bundle.
#[no_mangle]
pub unsafe extern "C" fn WKBundleInitialize(bundle: Ref, _user_data: Ref) {
    let Some(call) = Functions::load() else {
        return;
    };
    let world = (call.WKBundleScriptWorldCreateWorld)() as usize;
    let client = table(
        1,
        &[
            (DID_CREATE_PAGE, page_made as Ref),
            (WILL_DESTROY_PAGE, page_gone as Ref),
            (DID_RECEIVE_MESSAGE_TO_PAGE, told as Ref),
        ],
    );
    (call.WKBundleSetClient)(bundle, client.as_ptr());
    let _ = BUNDLE.set(Bundle {
        call,
        bundle: bundle as usize,
        world,
        pages: Mutex::default(),
    });
}

/// One of WebKit's tables of callbacks. Callbacks are optional, and WebKit copies as many
/// as `version` has, which is never more than there's room for here.
fn table(version: usize, callbacks: &[(usize, Ref)]) -> [Ref; 64] {
    let mut table = [null(); 64];
    table[0] = version as Ref;
    for (at, callback) in callbacks {
        table[2 + at] = *callback;
    }
    table
}

unsafe extern "C" fn page_made(_bundle: Ref, page: Ref, _: Ref) {
    let Some(own) = BUNDLE.get() else { return };
    let client = table(0, &[(DID_CLEAR_WINDOW_OBJECT, document_made as Ref)]);
    (own.call.WKBundlePageSetPageLoaderClient)(page, client.as_ptr());
    own.pages.lock().unwrap().push(page as usize);
    // A page gets a new process when it goes to another site, and the script with it.
    let mut script = null();
    own.with_text(INIT, |name| {
        (own.call.WKBundlePostSynchronousMessage)(own.bundle as Ref, name, page, &mut script);
    });
    if script.is_null() {
        return;
    }
    if (own.call.WKGetTypeID)(script) == (own.call.WKStringGetTypeID)() {
        (own.call.WKBundlePageAddUserScriptInWorld)(
            page,
            script,
            own.world as Ref,
            AT_DOCUMENT_START,
            TOP_FRAME_ONLY,
        );
    }
    (own.call.WKRelease)(script);
}

unsafe extern "C" fn page_gone(_bundle: Ref, page: Ref, _: Ref) {
    if let Some(own) = BUNDLE.get() {
        own.pages.lock().unwrap().retain(|p| *p != page as usize);
    }
}

/// A new document: give our world's `window` its `__post`, before any script runs.
unsafe extern "C" fn document_made(_page: Ref, frame: Ref, world: Ref, _: Ref) {
    let Some(own) = BUNDLE.get() else { return };
    if world as usize != own.world || !(own.call.WKBundleFrameIsMainFrame)(frame) {
        return;
    }
    let context = (own.call.WKBundleFrameGetJavaScriptContextForWorld)(frame, world);
    let name = (own.call.JSStringCreateWithUTF8CString)(c"__post".as_ptr());
    let function = (own.call.JSObjectMakeFunctionWithCallback)(context, name, post);
    (own.call.JSObjectSetProperty)(
        context,
        (own.call.JSContextGetGlobalObject)(context),
        name,
        function,
        FIXED,
        std::ptr::null_mut(),
    );
    (own.call.JSStringRelease)(name);
}

/// `window.__post(text)`.
unsafe extern "C" fn post(
    context: Ref,
    _function: Ref,
    _this: Ref,
    count: usize,
    arguments: *const Ref,
    _error: *mut Ref,
) -> Ref {
    let own = BUNDLE.get().expect("made by it");
    if count > 0 {
        if let (Some(page), Some(text)) = (own.page_of(context), own.text_of(context, *arguments)) {
            own.say(page, POST, &text);
        }
    }
    (own.call.JSValueMakeUndefined)(context)
}

/// The helper wants something done in `page`.
unsafe extern "C" fn told(_bundle: Ref, page: Ref, name: Ref, body: Ref, _: Ref) {
    let Some(own) = BUNDLE.get() else { return };
    let (name, body) = (own.string(name), own.string(body));
    if name == EVAL {
        let _ = own.run(page, &body);
    } else if name == QUERY {
        let Some((id, script)) = body.split_once('\n') else {
            return;
        };
        let (worked, text) = match own.run(page, script) {
            Ok(text) => (1, text),
            Err(text) => (0, text),
        };
        own.say(page, ANSWER, &format!("{id}\n{worked}\n{text}"));
    }
}

impl Bundle {
    /// Run `script` in our world of `page`'s document: its result as text, or its error.
    unsafe fn run(&self, page: Ref, script: &str) -> Result<String, String> {
        let frame = (self.call.WKBundlePageGetMainFrame)(page);
        let context =
            (self.call.WKBundleFrameGetJavaScriptContextForWorld)(frame, self.world as Ref);
        if context.is_null() {
            return Err("the page has no document".into());
        }
        let script = CString::new(script).map_err(|_| "the script holds a zero byte")?;
        let script = (self.call.JSStringCreateWithUTF8CString)(script.as_ptr());
        let mut error = null();
        let value = (self.call.JSEvaluateScript)(context, script, null(), null(), 1, &mut error);
        (self.call.JSStringRelease)(script);
        let text = |value| self.text_of(context, value);
        if value.is_null() {
            return Err(text(error).unwrap_or_else(|| "it failed".into()));
        }
        text(value).ok_or_else(|| "the result can't be text".into())
    }

    /// The page whose document `context` belongs to.
    unsafe fn page_of(&self, context: Ref) -> Option<Ref> {
        let global = (self.call.JSContextGetGlobalObject)(context);
        let pages = self.pages.lock().unwrap().clone();
        pages.into_iter().map(|page| page as Ref).find(|page| {
            let frame = (self.call.WKBundlePageGetMainFrame)(*page);
            let theirs =
                (self.call.WKBundleFrameGetJavaScriptContextForWorld)(frame, self.world as Ref);
            !theirs.is_null() && (self.call.JSContextGetGlobalObject)(theirs) == global
        })
    }

    unsafe fn say(&self, page: Ref, name: &str, text: &str) {
        self.with_text(name, |name| {
            self.with_text(text, |text| {
                (self.call.WKBundlePagePostMessage)(page, name, text)
            });
        });
    }

    /// Call `with` with `text` as one of WebKit's strings.
    unsafe fn with_text(&self, text: &str, with: impl FnOnce(Ref)) {
        let text = (self.call.WKStringCreateWithUTF8CStringWithLength)(text.as_ptr(), text.len());
        with(text);
        (self.call.WKRelease)(text);
    }

    /// One of WebKit's strings as text.
    unsafe fn string(&self, string: Ref) -> String {
        if string.is_null() || (self.call.WKGetTypeID)(string) != (self.call.WKStringGetTypeID)() {
            return String::new();
        }
        let room = (self.call.WKStringGetMaximumUTF8CStringSize)(string);
        filled(room, |to, room| {
            (self.call.WKStringGetUTF8CString)(string, to, room)
        })
    }

    /// A script's value as text, unless it's too long or has none.
    unsafe fn text_of(&self, context: Ref, value: Ref) -> Option<String> {
        if value.is_null() {
            return None;
        }
        let mut error = null();
        let string = (self.call.JSValueToStringCopy)(context, value, &mut error);
        if string.is_null() {
            return None;
        }
        let short = (self.call.JSStringGetLength)(string) <= MAX_TEXT;
        let text = short.then(|| {
            let room = (self.call.JSStringGetMaximumUTF8CStringSize)(string);
            filled(room, |to, room| {
                (self.call.JSStringGetUTF8CString)(string, to, room)
            })
        });
        (self.call.JSStringRelease)(string);
        text
    }
}

/// Text from a function that fills in up to so many bytes and says how many it wrote, the
/// last of them a zero.
fn filled(room: usize, fill: impl FnOnce(*mut u8, usize) -> usize) -> String {
    let mut bytes = vec![0u8; room];
    let wrote = fill(bytes.as_mut_ptr(), room);
    bytes.truncate(wrote.saturating_sub(1));
    String::from_utf8_lossy(&bytes).into_owned()
}

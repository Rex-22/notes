//! Requests from macOS that winit does not pass on: opening files from the Finder, and quitting
//! from the menu, the Dock or when logging out, which would otherwise discard unsaved changes.

use crate::events::{self, Event};
use objc2::{
    ffi, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel,
};
use objc2_foundation::{NSArray, NSURL};
use std::sync::atomic::{AtomicBool, Ordering};

static SAFE_TO_QUIT: AtomicBool = AtomicBool::new(true);

pub fn set_safe_to_quit(safe: bool) {
    SAFE_TO_QUIT.store(safe, Ordering::Relaxed);
}

/// Makes sure the user sees what comes next. macOS does not draw covered and minimized windows, and
/// without drawing, Bevy does not run.
fn show(app: &AnyObject) {
    // SAFETY: AppKit calls us on the main thread, and these are methods of `NSApplication` and
    // `NSWindow` with their documented signatures.
    unsafe {
        let windows: Retained<NSArray<AnyObject>> = msg_send![app, windows];
        for window in &windows {
            let minimized: bool = msg_send![&*window, isMiniaturized];
            if minimized {
                let _: () = msg_send![&*window, deminiaturize: app];
            }
        }
        let _: () = msg_send![app, activateIgnoringOtherApps: true];
    }
}

extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, app: &AnyObject) -> usize {
    const CANCEL: usize = 0;
    const NOW: usize = 1;
    if SAFE_TO_QUIT.load(Ordering::Relaxed) {
        return NOW;
    }
    show(app);
    events::send(Event::Quit);
    CANCEL
}

extern "C-unwind" fn open_urls(_: &AnyObject, _: Sel, app: &AnyObject, urls: &NSArray<NSURL>) {
    if let Some(path) = urls.firstObject().and_then(|url| url.path()) {
        show(app);
        events::send(Event::Open(path.to_string().into()));
    }
}

/// Adds the missing methods to winit's application delegate. Has to be called on the main thread,
/// after the event loop has been created and before it runs.
pub fn install() {
    // SAFETY: We are on the main thread, the methods have the signatures AppKit documents for
    // them, and `class_addMethod` leaves methods alone that already exist.
    unsafe {
        let Some(class) = AnyClass::get(c"NSApplication") else {
            return;
        };
        let app: Retained<AnyObject> = msg_send![class, sharedApplication];
        let delegate: Option<Retained<AnyObject>> = msg_send![&*app, delegate];
        let Some(delegate) = delegate else {
            return;
        };
        let class = std::ptr::from_ref(delegate.class()).cast_mut();
        type Terminate = extern "C-unwind" fn(&AnyObject, Sel, &AnyObject) -> usize;
        ffi::class_addMethod(
            class,
            sel!(applicationShouldTerminate:),
            std::mem::transmute::<Terminate, Imp>(should_terminate),
            c"Q@:@".as_ptr(),
        );
        type OpenUrls = extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, &NSArray<NSURL>);
        ffi::class_addMethod(
            class,
            sel!(application:openURLs:),
            std::mem::transmute::<OpenUrls, Imp>(open_urls),
            c"v@:@@".as_ptr(),
        );
        // AppKit looks up what a delegate can do when it is set.
        let none: Option<&AnyObject> = None;
        let _: () = msg_send![&*app, setDelegate: none];
        let _: () = msg_send![&*app, setDelegate: &*delegate];
    }
}

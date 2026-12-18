//! macOS menu bar extra: stays in the status bar when windows are minimized.
use gpui::*;

#[cfg(not(target_os = "macos"))]
pub fn install(_: &mut App, _: fn(bool, &mut App)) {}

#[cfg(target_os = "macos")]
pub fn install(cx: &mut App, open_main: fn(bool, &mut App)) {
    APP.with(|app| *app.borrow_mut() = Some((cx.to_async(), open_main)));
    unsafe { install_item() }
}

#[cfg(target_os = "macos")]
use objc::{
    class, declare::ClassDecl, msg_send, sel, sel_impl,
    runtime::{Class, Object, Sel, YES},
};
#[cfg(target_os = "macos")]
use std::{cell::RefCell, ffi::CString, ptr};

#[cfg(target_os = "macos")]
thread_local! {
    static APP: RefCell<Option<(AsyncApp, fn(bool, &mut App))>> = const { RefCell::new(None) };
    static ITEM: RefCell<*mut Object> = const { RefCell::new(ptr::null_mut()) };
}

#[cfg(target_os = "macos")]
fn ns_string(s: &str) -> *mut Object {
    let c = CString::new(s).unwrap();
    unsafe { msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()] }
}

#[cfg(target_os = "macos")]
unsafe fn deminiaturize_windows() {
    let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
    let _: () = msg_send![app, activateIgnoringOtherApps: YES];
    let windows: *mut Object = msg_send![app, windows];
    let count: usize = msg_send![windows, count];
    for i in 0..count {
        let w: *mut Object = msg_send![windows, objectAtIndex: i];
        let mini: bool = msg_send![w, isMiniaturized];
        if mini {
            let _: () = msg_send![w, deminiaturize: ptr::null_mut::<Object>()];
        }
    }
}

#[cfg(target_os = "macos")]
fn show_windows() {
    APP.with(|app| {
        let Some((cx, open_main)) = app.borrow().clone() else { return };
        cx.foreground_executor().clone().spawn(async move {
            let _ = cx.update(|cx| {
                unsafe { deminiaturize_windows() }
                cx.activate(true);
                let mut shown = false;
                for handle in cx.windows() {
                    if let Some(handle) = handle.downcast::<crate::app::Workspace>() {
                        let _ = handle.update(cx, |_, window, _| window.activate_window());
                        shown = true;
                    }
                }
                if !shown { open_main(false, cx) }
            });
        }).detach();
    });
}

#[cfg(target_os = "macos")]
fn quit_app() {
    APP.with(|app| {
        let Some((cx, _)) = app.borrow().clone() else { return };
        cx.foreground_executor().clone().spawn(async move {
            let _ = cx.update(|cx| cx.quit());
        }).detach();
    });
}

#[cfg(target_os = "macos")]
extern "C" fn on_show(_: &Object, _: Sel, _: *mut Object) { show_windows() }
#[cfg(target_os = "macos")]
extern "C" fn on_quit(_: &Object, _: Sel, _: *mut Object) { quit_app() }

#[cfg(target_os = "macos")]
fn target_class() -> &'static Class {
    if let Some(c) = Class::get("QuietStatusTarget") { return c }
    let mut decl = ClassDecl::new("QuietStatusTarget", class!(NSObject)).expect("QuietStatusTarget");
    unsafe {
        decl.add_method(sel!(showWindows:), on_show as extern "C" fn(&Object, Sel, *mut Object));
        decl.add_method(sel!(quitApp:), on_quit as extern "C" fn(&Object, Sel, *mut Object));
    }
    decl.register()
}

#[cfg(target_os = "macos")]
unsafe fn install_item() {
    if !ITEM.with(|i| i.borrow().is_null()) { return }
    let png = include_bytes!("../assets/branding/menubar-icon.png");
    let data: *mut Object = msg_send![class!(NSData), dataWithBytes: png.as_ptr() length: png.len()];
    let image: *mut Object = msg_send![class!(NSImage), alloc];
    let image: *mut Object = msg_send![image, initWithData: data];
    if image.is_null() { return }
    #[repr(C)]
    struct NSSize { width: f64, height: f64 }
    let _: () = msg_send![image, setSize: NSSize { width: 18., height: 18. }];
    let bar: *mut Object = msg_send![class!(NSStatusBar), systemStatusBar];
    // NSSquareStatusItemLength == -2
    let item: *mut Object = msg_send![bar, statusItemWithLength: -2f64];
    let item: *mut Object = msg_send![item, retain];
    let button: *mut Object = msg_send![item, button];
    if !button.is_null() {
        let _: () = msg_send![button, setImage: image];
        let _: () = msg_send![button, setToolTip: ns_string(crate::settings::tr("书黎", "Shuli"))];
    }
    let _: () = msg_send![image, release];

    let target: *mut Object = msg_send![target_class(), new];
    let menu: *mut Object = msg_send![class!(NSMenu), new];
    let show_title = ns_string(&crate::settings::tr("显示窗口", "Show Window"));
    let show: *mut Object = msg_send![class!(NSMenuItem), alloc];
    let show: *mut Object = msg_send![show, initWithTitle: show_title action: sel!(showWindows:) keyEquivalent: ns_string("")];
    let _: () = msg_send![show, setTarget: target];
    let _: () = msg_send![menu, addItem: show];
    let _: () = msg_send![show, release];
    let sep: *mut Object = msg_send![class!(NSMenuItem), separatorItem];
    let _: () = msg_send![menu, addItem: sep];
    let quit_title = ns_string(crate::settings::tr("退出书黎", "Quit Shuli"));
    let quit: *mut Object = msg_send![class!(NSMenuItem), alloc];
    let quit: *mut Object = msg_send![quit, initWithTitle: quit_title action: sel!(quitApp:) keyEquivalent: ns_string("")];
    let _: () = msg_send![quit, setTarget: target];
    let _: () = msg_send![menu, addItem: quit];
    let _: () = msg_send![quit, release];
    let _: () = msg_send![item, setMenu: menu];
    let _: () = msg_send![menu, release];
    ITEM.with(|i| *i.borrow_mut() = item);
}

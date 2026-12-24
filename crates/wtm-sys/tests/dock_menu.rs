//! The Dock's menu, asked for as macOS does. AppKit belongs to the main
//! thread, so this runs without the test harness.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSApplication, NSApplicationDelegate, NSControlStateValueOn, NSMenu};
    use wtm_sys::dock::{Choices, add_menu, on_reopen};

    define_class!(
        // SAFETY: NSObject has no rules for subclasses; no Drop.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}
        unsafe impl NSApplicationDelegate for Delegate {}
    );

    static SELECTED: AtomicUsize = AtomicUsize::new(1);

    let main = MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(main);
    let choices = || Choices {
        title: "Dock icon".into(),
        items: vec!["One".into(), "Two".into(), "Three".into()],
        selected: SELECTED.load(Ordering::Relaxed),
    };
    let choose = |index| SELECTED.store(index, Ordering::Relaxed);
    assert!(!add_menu(choices, choose), "no delegate yet");

    // SAFETY: NSObject's plain initializer.
    let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(main), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    assert!(add_menu(choices, choose));
    assert!(!add_menu(choices, choose), "one menu only");

    let ask = || -> Retained<NSMenu> {
        // SAFETY: the method was just added and returns a menu.
        let menu: Option<Retained<NSMenu>> =
            unsafe { msg_send![&*delegate, applicationDockMenu: &*app] };
        let menu = menu.expect("a menu");
        let parent = menu.itemAtIndex(0).expect("the submenu's item");
        assert_eq!(parent.title().to_string(), "Dock icon");
        parent.submenu().expect("a submenu")
    };
    let checked = |menu: &NSMenu| -> Vec<bool> {
        (0..menu.numberOfItems())
            .map(|i| menu.itemAtIndex(i).unwrap().state() == NSControlStateValueOn)
            .collect()
    };
    let menu = ask();
    assert_eq!(checked(&menu), [false, true, false]);
    let item = menu.itemAtIndex(2).unwrap();
    let target: Retained<AnyObject> = item.target().expect("a target");
    // SAFETY: the item's own action, with the item as sender.
    let sent =
        unsafe { app.sendAction_to_from(item.action().unwrap(), Some(&target), Some(&item)) };
    assert!(sent);
    assert_eq!(SELECTED.load(Ordering::Relaxed), 2);
    assert_eq!(checked(&ask()), [false, false, true]);

    static REOPENED: AtomicUsize = AtomicUsize::new(0);
    assert!(on_reopen(|| {
        REOPENED.fetch_add(1, Ordering::Relaxed);
    }));
    // SAFETY: the method was just added and returns a BOOL.
    let handled: bool = unsafe {
        msg_send![&*delegate, applicationShouldHandleReopen: &*app, hasVisibleWindows: false]
    };
    assert!(handled);
    assert_eq!(REOPENED.load(Ordering::Relaxed), 1);
    println!("the Dock's menu offers the choices and takes one: ok");
}

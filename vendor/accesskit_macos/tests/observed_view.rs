//! Added for RustMTM. Views belong to the main thread, so this runs without
//! the test harness.
use accesskit::{ActionHandler, ActionRequest, ActivationHandler, TreeUpdate};
use accesskit_macos::SubclassingAdapter;
use objc2::{ffi::object_getClass, msg_send, msg_send_id, rc::Id, runtime::AnyClass, ClassType};
use objc2_app_kit::NSView;
use objc2_foundation::{ns_string, MainThreadMarker, NSObject, NSString};
use std::ffi::c_void;

struct Handler;
impl ActivationHandler for Handler {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        None
    }
}
impl ActionHandler for Handler {
    fn do_action(&mut self, _: ActionRequest) {}
}

fn main() {
    let main = MainThreadMarker::new().expect("the main thread");
    let path: &NSString = ns_string!("nextResponder");
    let observer = NSObject::new();
    let context = std::ptr::null_mut::<c_void>();
    for observed in [false, true] {
        let view: Id<NSView> = unsafe { msg_send_id![main.alloc::<NSView>(), init] };
        let pointer = Id::as_ptr(&view) as *mut c_void;
        let adapter = unsafe { SubclassingAdapter::new(pointer, Handler, Handler) };
        if observed {
            let _: () = unsafe {
                msg_send![&view, addObserver: &*observer, forKeyPath: path, options: 0usize, context: context]
            };
        }
        drop(adapter);
        if observed {
            // Raises an exception when the class was set back.
            let _: () = unsafe {
                msg_send![&view, removeObserver: &*observer, forKeyPath: path, context: context]
            };
        } else {
            let class: *const AnyClass = unsafe { object_getClass(pointer.cast()) }.cast();
            assert!(std::ptr::eq(class, NSView::class()), "as before the adapter");
        }
    }
    println!("an observer can be removed after the adapter is gone: ok");
}
